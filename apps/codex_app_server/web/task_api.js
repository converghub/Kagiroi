// Kagiroi Task API client: the only module that talks to the host server.
// It has no DOM access. Any client (this workbench, a later native or Rust UI)
// uses the same HTTP contract, described by GET /api. Request validation,
// exact approval and artifact digest verification stay on the server; a client
// only sends requests and projects the records it gets back.
(function () {
  'use strict';
  const enc = encodeURIComponent;
  const TIMEOUT_MS = 8000;

  // One request: a JSON record, or a typed Error (message = server error code,
  // .status = HTTP status, .detail = server detail when present, .kind =
  // 'http' for a server answer, 'timeout' when the server did not answer in
  // time, 'network' when it could not be reached at all).
  async function call(path, opts = {}, wait = TIMEOUT_MS) {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), wait);
    let r;
    try {
      r = await fetch(path, { cache: 'no-store', signal: ctl.signal, ...opts });
    } catch (e) {
      const err = new Error(e.name === 'AbortError' ? 'request_timeout' : 'server_unreachable');
      err.status = 0; err.kind = e.name === 'AbortError' ? 'timeout' : 'network';
      clearTimeout(timer);
      throw err;
    }
    try {
      let data = null;
      try { data = await r.json(); } catch (_) { data = null; }
      if (!r.ok || !data || data.ok === false) {
        const err = new Error((data && data.error) || 'http_' + r.status);
        err.status = r.status; err.kind = 'http';
        if (data && typeof data.detail === 'string') err.detail = data.detail;
        if (data && data.record_integrity) err.recordIntegrity = data.record_integrity;
        throw err;
      }
      return data;
    } catch (e) {
      if (e.name === 'AbortError') { const err = new Error('request_timeout'); err.status = 0; err.kind = 'timeout'; throw err; }
      throw e;
    } finally { clearTimeout(timer); }
  }
  const post = body => ({ method: 'POST', headers: { 'Content-Type': 'application/json' }, body: typeof body === 'string' ? body : JSON.stringify(body) });

  // ---------------------------------------------------------- owner presence
  // The owner's passkey (#445, WebAuthn with user verification). The server
  // issues every one-time challenge, bound to one purpose and the exact values
  // of one owner action, and verifies what the browser returns; this module
  // only runs the browser ceremony and sends its result. Binary values travel
  // as base64url without padding. Nothing is stored in the browser.
  function presenceError(code) {
    const err = new Error(code);
    err.status = 0; err.kind = 'presence';
    return err;
  }
  function b64u(value) {
    const bytes = value instanceof Uint8Array ? value : new Uint8Array(value);
    let text = '';
    for (let i = 0; i < bytes.length; i++) text += String.fromCharCode(bytes[i]);
    return btoa(text).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }
  function unb64u(text) {
    if (typeof text !== 'string' || !/^[A-Za-z0-9_-]*$/.test(text) || text.length % 4 === 1) throw presenceError('presence_encoding_invalid');
    const raw = atob(text.replace(/-/g, '+').replace(/_/g, '/') + '==='.slice((text.length + 3) % 4));
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    return bytes;
  }
  const hex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
  // A passkey's RP ID is 'localhost': WebAuthn cannot use an IP address, so
  // the ceremonies run only on this same page at http://localhost:<port>/.
  function passkeyPage(loc) {
    const l = loc || window.location;
    return { ok: l.protocol === 'http:' && l.hostname === 'localhost', url: 'http://localhost' + (l.port ? ':' + l.port : '') + '/' + (l.hash || '') };
  }
  // The browser refused or the person cancelled: a typed reason, never a guess.
  function ceremonyError(e) {
    return presenceError(e && (e.name === 'NotAllowedError' || e.name === 'AbortError') ? 'presence_cancelled'
      : e && e.name === 'NotSupportedError' ? 'presence_algorithm_unsupported'
      : e && e.name === 'InvalidStateError' ? 'presence_credential_exists' : 'presence_ceremony_failed');
  }
  // One assertion for `purpose` and `binding` (the server's challenge; the
  // registered passkeys it allows; user verification required). `onChallenge`
  // hears once the challenge exists, with how long it is good for, so the
  // signing sheet's countdown starts with it.
  async function presenceAssert(purpose, binding, onChallenge) {
    const c = await call('/owner/presence/challenge', post({ purpose, binding }));
    if (onChallenge) onChallenge(c.timeout_ms);
    let credential;
    try {
      credential = await navigator.credentials.get({ publicKey: {
        challenge: unb64u(c.challenge), rpId: c.rp_id, userVerification: 'required', timeout: c.timeout_ms,
        allowCredentials: (c.allow_credentials || []).map(x => ({ type: 'public-key', id: unb64u(x.id) })),
      } });
    } catch (e) { throw ceremonyError(e); }
    if (!credential) throw presenceError('presence_cancelled');
    const r = credential.response;
    return {
      challenge: c.challenge, credential_id: b64u(credential.rawId),
      client_data_json: b64u(r.clientDataJSON), authenticator_data: b64u(r.authenticatorData),
      signature: b64u(r.signature), user_handle: r.userHandle && r.userHandle.byteLength ? b64u(r.userHandle) : null,
      authenticator_attachment: credential.authenticatorAttachment || null,
    };
  }
  // The exact approval with an assertion bound to its four values and Task.
  async function approveWithPresence(id, approval, onChallenge) {
    const owner_presence = await presenceAssert('approve_reflection', {
      task_id: id, approved_sequence: approval.approved_sequence, review_diff_sha256: approval.review_diff_sha256,
      source_commit: approval.source_commit, target_branch: approval.target_branch,
    }, onChallenge);
    return call('/tasks/' + enc(id) + '/approve', post(Object.assign({}, approval, { owner_presence })));
  }
  // An external resident Task (#449): making a resident the writer needs the
  // owner's passkey, bound to that resident, the operations its admission
  // granted and the Task's writer epoch now (the binding comes from the
  // record: task_view.js writerBinding). The server recomputes it.
  async function assignWriter(id, binding, onChallenge) {
    const owner_presence = await presenceAssert('assign_writer', binding, onChallenge);
    return call('/owner/tasks/' + enc(id) + '/writer', post({ subject_id: binding.subject_id, owner_presence }));
  }
  // One run of a fixed candidate outside the isolation: the owner's passkey
  // for exactly the diff on the page and that run (task_view.js
  // bootCheckBinding); the server recomputes it. Stopping grants nothing.
  async function runBootCheck(id, binding, onChallenge) {
    const owner_presence = await presenceAssert('run_boot_check', binding, onChallenge);
    return call('/owner/tasks/' + enc(id) + '/boot-check', post({ fix_id: binding.fix_id, owner_presence }));
  }
  const stopBootCheck = (id, fixId) => call('/owner/tasks/' + enc(id) + '/boot-check/stop', post({ fix_id: fixId }));
  // The resident entrance's owner calls (#448, #449): admitting an
  // application needs the owner's passkey for exactly the request the server
  // listed with it (purpose admit_resident and its binding), sent back as it
  // came; nothing of it is built here. The display name and provider are the
  // owner's own choice. Through the authorization page the server compares
  // the six characters again, before the assertion is consumed.
  async function admitResident(id, request, approval, onChallenge) {
    if (!request || request.purpose !== 'admit_resident' || !request.binding || typeof request.binding !== 'object') throw presenceError('presence_request_missing');
    const owner_presence = await presenceAssert(request.purpose, request.binding, onChallenge);
    const body = { display_name: approval.display_name, provider: approval.provider, owner_presence };
    if (approval.oauth_confirmation) body.oauth_confirmation = approval.oauth_confirmation;
    return call('/owner/admissions/' + enc(id) + '/approve', post(body));
  }
  // The first passkey's one-time code as the server printed it (letters and
  // digits; any separator or case is dropped), or null.
  const bootstrapCode = text => (text ? String(text).toUpperCase().replace(/[^0-9A-Z]/g, '') : null) || null;
  // Registers this device's passkey. The first one needs the code the server
  // printed at start; adding another needs an assertion of a registered one
  // for the new credential's ID and public key.
  async function registerPresence(label, code) {
    const bootstrap = bootstrapCode(code);
    const o = await call('/owner/presence/register/options', post(bootstrap ? { bootstrap_code: bootstrap } : {}));
    let credential;
    try {
      credential = await navigator.credentials.create({ publicKey: {
        challenge: unb64u(o.challenge), rp: { id: o.rp.id, name: o.rp.name },
        user: { id: unb64u(o.user.id), name: o.user.name, displayName: o.user.display_name },
        pubKeyCredParams: o.pub_key_cred_params,
        authenticatorSelection: { userVerification: 'required', residentKey: 'preferred' },
        attestation: 'none', timeout: o.timeout_ms,
        excludeCredentials: (o.exclude_credentials || []).map(x => ({ type: 'public-key', id: unb64u(x.id) })),
      } });
    } catch (e) { throw ceremonyError(e); }
    if (!credential) throw presenceError('presence_cancelled');
    const r = credential.response;
    const authData = new Uint8Array(r.getAuthenticatorData());
    let spki = typeof r.getPublicKey === 'function' ? r.getPublicKey() : null;
    // Browsers may export an AKP credential only through authenticatorData.
    if (!spki && r.getPublicKeyAlgorithm() === -50 && authData.length >= 55) {
      const offset = 55 + (authData[53] << 8) + authData[54];
      const cose = [0xa3, 1, 7, 3, 0x38, 49, 0x20, 0x59, 0x0a, 0x20];
      const start = offset + cose.length;
      if (start + 2592 <= authData.length && cose.every((b, i) => authData[offset + i] === b)) {
        // RFC 9881 SubjectPublicKeyInfo for id-ml-dsa-87 with absent parameters.
        const prefix = [0x30,0x82,0x0a,0x32,0x30,0x0b,0x06,0x09,0x60,0x86,0x48,0x01,0x65,0x03,0x04,0x03,0x13,0x03,0x82,0x0a,0x21,0];
        spki = new Uint8Array([...prefix, ...authData.subarray(start, start + 2592)]);
      }
    }
    if (!spki) throw presenceError('presence_public_key_unavailable');
    const body = { challenge: o.challenge, label, credential: {
      id: b64u(credential.rawId), client_data_json: b64u(r.clientDataJSON),
      authenticator_data: b64u(authData), public_key_spki: b64u(spki),
      public_key_algorithm: r.getPublicKeyAlgorithm(), authenticator_attachment: credential.authenticatorAttachment || null,
    } };
    if (bootstrap) body.bootstrap_code = bootstrap;
    if (o.requires_owner_presence) {
      const sha = async bytes => hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)));
      body.owner_presence = await presenceAssert('register_presence_credential', {
        credential_id_sha256: await sha(credential.rawId), public_key_spki_sha256: await sha(spki),
      });
    }
    return call('/owner/presence/register', post(body));
  }

  async function artifactText(id, name) {
    const r = await fetch('/artifacts/' + enc(id) + '/' + enc(name), { cache: 'no-store' });
    if (!r.ok) {
      let code = 'artifact_unavailable';
      try { code = (await r.json()).error || code; } catch (_) { /* not json */ }
      const err = new Error(code); err.status = r.status; throw err;
    }
    return r.text();
  }

  window.KagiroiTaskApi = Object.freeze({
    describe: () => call('/api'),
    context: () => call('/context'),
    health: () => call('/health'),
    // The configured repository's HEAD commit and whether its tree is clean.
    source: () => call('/source'),
    verificationPreview: paths => call('/verification-preview', post(paths)),
    // With the generation of the previous answer, an unchanged store answers
    // {unchanged: true} instead of the whole list.
    list: since => call(since ? '/tasks?since=' + enc(since) : '/tasks'),
    get: id => call('/tasks/' + enc(id)),
    // How the accepted branches fit, and which open scopes meet. The server
    // may check for 15 s before it answers.
    integration: () => call('/integration', {}, 20000),
    // Unrecorded output of the running step (display only).
    live: id => call('/live/' + enc(id)),
    events: (id, after) => call('/events/' + enc(id) + (after ? '?after=' + after : '')),
    artifacts: id => call('/artifacts/' + enc(id)),
    artifactText,
    evidence: id => call('/evidence/' + enc(id)),
    submit: request => call('/tasks', post(request)),
    cancel: id => call('/tasks/' + enc(id) + '/cancel', post('{}')),
    approve: (id, approval) => call('/tasks/' + enc(id) + '/approve', post(approval)),
    // An external resident Task (#449): its candidate as the owner reviews it,
    // and the owner's actions on its residents.
    candidate: id => call('/tasks/' + enc(id) + '/candidate'),
    revokeResident: (id, subject) => call('/owner/tasks/' + enc(id) + '/residents/' + enc(subject) + '/revoke', post('{}')),
    clearWriter: id => call('/owner/tasks/' + enc(id) + '/writer', post({ subject_id: null })),
    assignWriter,
    runBootCheck,
    stopBootCheck,
    // The resident entrance (#448): who is here and what arrived in this run
    // (no code, token or six characters), the applications with the request
    // their approval needs, and the owner's actions. Only admitting needs the
    // passkey; every reduction is one request without it.
    roster: () => call('/owner/roster'),
    invite: request => call('/owner/invitations', post(request)),
    cancelInvitation: id => call('/owner/invitations/' + enc(id) + '/cancel', post('{}')),
    admissions: () => call('/owner/admissions'),
    admitResident,
    denyAdmission: id => call('/owner/admissions/' + enc(id) + '/deny', post('{}')),
    attachConnection: (id, request) => call('/owner/connections/' + enc(id) + '/attach', post(request)),
    revokeConnection: id => call('/owner/connections/' + enc(id) + '/revoke', post('{}')),
    closeEntrance: () => call('/owner/entrance/close', post('{}')),
    revokeAll: () => call('/owner/entrance/revoke-all', post('{}')),
    // Work unit 4 (#452): the owner's review of a passed fix, its
    // withdrawal, aborting a handoff, settling an unknown result after
    // checking. None of them grants anything; the approval itself is
    // approveWithPresence.
    requestReview: (id, fixId) => call('/tasks/' + enc(id) + '/review', post({ fix_id: fixId })),
    withdrawReview: id => call('/tasks/' + enc(id) + '/review/withdraw', post('{}')),
    abortHandoff: id => call('/tasks/' + enc(id) + '/handoff/abort', post('{}')),
    resolveOperation: (id, operationId, resolution) => call('/tasks/' + enc(id) + '/operations/' + enc(operationId) + '/resolve',
      post({ outcome: resolution.outcome, effect: resolution.effect })),
    // Owner presence (#445): the server's answer, the passkey ceremonies and
    // the page where they can run.
    presence: () => call('/owner/presence'),
    presenceAssert,
    approveWithPresence,
    registerPresence,
    passkeyPage,
    base64url: Object.freeze({ encode: b64u, decode: unb64u }),
  });
})();
