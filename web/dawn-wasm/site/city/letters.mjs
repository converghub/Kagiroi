// A personal, origin-local atlas. No server, transport, executable payload
// or OS permission is exchanged. Incoming cards never run the local plan.
import { bundleGeneration } from '../assets.mjs';
import { updateKey } from './update-links.mjs';
import { checkBuild, checkReturn, issue, issueCad, issueCircuit, issueRecipe, issueReturn, linkedPrograms, localIdentity,
  measurement, newKey, provenance, readToken, requireCard, transferHint, verifyLetter } from './letters-wire.mjs';

const store = 'cities';
const atlasVersion = 'kagiroi.city.atlas.ml-dsa-87.v2';
const pendingMigration = Symbol('unacknowledged legacy record');
const migration = '旧版の鍵と受信履歴は保管中です。新しい街のIDを作成してください。';

export function atlasKey(build) {
  checkBuild(build);
  return 'ml-dsa-87.v2:' + build;
}

const refresh = '街の状態が変わりました。最新の記録を開いてください。';

// The update callback is synchronous. Signing and checking happen before
// the transaction; a concurrent tab cannot replace the state we checked.
async function access(build, change) {
  const db = await new Promise((resolve, reject) => {
    const request = indexedDB.open('kagiroi.city.atlas.v1', 1);
    request.onupgradeneeded = () => request.result.createObjectStore(store);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction(store, change ? 'readwrite' : 'readonly');
      let failure, result;
      tx.oncomplete = () => resolve(result);
      tx.onabort = () => reject(failure || tx.error || Error('街の記録を保存できません。'));
      const cities = tx.objectStore(store);
      const slot = atlasKey(build);
      // Check both slots in the very transaction that can create a signer.
      // Only inspect the old index. Never decrypt, replay, rewrite or delete
      // an old key, drawing ledger or feature journal, even on migration.
      const legacy = cities.getKey(build), present = cities.getKey(slot);
      const pending = cities.get(slot);
      pending.onsuccess = () => {
        try {
          result = pending.result;
          if (present.result !== undefined) requireCard(result?.schema === atlasVersion, refresh);
          if (legacy.result !== undefined && !Object.hasOwn(result ?? {}, 'pair')) {
            result ??= { schema: atlasVersion, id: 'guest-legacy-' + build, tape: [] };
            Object.defineProperty(result, pendingMigration, { value: true });
          }
          const update = change?.(result);
          if (update) {
            requireCard(update.schema === atlasVersion, refresh);
            cities.put(result = update, slot);
          }
        } catch (error) { failure = error; tx.abort(); }
      };
    });
  } finally { db.close(); }
}

// Reconstruct from signed cards rather than a mutable 'verified' flag.
// A withdrawal received before the offer is also a high-water mark.
async function remember(state, event, token) {
  const { id, kind, seq, trial, parent } = event;
  const own = id === state.id;
  if (kind==='return') {
    const source=state.offers.get(parent), branch=state.offers.get(event.report.branch);
    requireCard(source && branch && (own || branch.id===state.id) && !state.returns.has(branch.digest),
      '往復報告は元の街と派生した街で、有効な2通につき1回だけ記録できます。');
    await checkReturn(source,branch,event);
    state.returns.set(branch.digest,{...event,outgoing:own?token:null});
    return;
  }
  const older = state.latest.get(id);
  const previous = older?.seq ?? 0;
  requireCard(seq > previous, 'すでに開いた便りか、撤回済みの古い記録です。');
  if (own) requireCard(seq === previous + 1, '自分の街の履歴が欠けています。');
  if (kind === 'withdraw' && seq === previous + 1) {
    requireCard(older && older.digest === parent, '撤回の対象が違います。');
  }
  if (trial) {
    requireCard(!state.runs.has(trial.run), '独立した新しい測定が必要です。');
    const source=state.offers.get(event.origin?.letter);
    if (!own && source?.id===state.id) await linkedPrograms(source,event);
    if (kind === 'receipt') {
      // An unsolicited report may refer only to our current signed offer.
      const original = own ? state.offers.get(parent) : state.latest.get(state.id);
      requireCard(original?.kind === 'offer' && original.id !== id &&
        original.digest === parent && original.plan === trial.plan,
      '再現報告の宛先か、対象の描画手順が違います。');
    }
    state.runs.add(trial.run);
  }
  if (older?.kind === 'offer') state.offers.delete(older.digest);
  if (kind === 'offer') state.offers.set(event.digest, event);
  if (older && older.kind !== 'withdraw') {
    state.history.push({ ...older, reason: kind === 'withdraw' ? 'withdrawn' : 'superseded' });
  }
  state.latest.set(id, event);
  if (own) state.outgoing = token;
}

function project(state) {
  const own = state.latest.get(state.id);
  const active = own && own.kind !== 'withdraw' ? own : null;
  const visits = [], peers = [], returns=[];
  const ended=new Set(state.history.map(e=>e.digest));
  for (const event of state.latest.values()) {
    if (event.id === state.id || event.kind === 'withdraw') continue;
    visits.push(ended.has(event.origin?.letter)?{...event,retired:true}:event);
    if (active && ((active.kind === 'offer' && event.kind === 'receipt' && event.parent === active.digest) ||
        (active.kind === 'receipt' && event.kind === 'offer' && active.parent === event.digest))) {
      peers.push({ ...event, local: active.trial });
    }
  }
  for (const item of state.returns.values()) {
    if (state.offers.has(item.parent) && state.offers.has(item.report.branch)) returns.push(item);
  }
  // Once the author retires a contribution, keep the recipient's verified
  // local installation but stop exporting that letter as a new invitation.
  const retired=Boolean(active?.origin && !state.offers.has(active.origin.letter));
  return { id: state.id, name: state.name, signed: !state.id.startsWith('guest-'),
    active, visits, peers, retired, returns, outgoing: retired?null:state.outgoing,
    history: state.history.reverse(), role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false };
}

// verified is supplied by the local controller. It binds the exact trial to
// a passed independent comparison AND the owner's approved, installed plan.
// A card, a number or an object with pixels:true is never sufficient.
export async function openAtlas(build, { writable = () => false, verified = () => false } = {}) {
  checkBuild(build);
  const writer = () => requireCard(writable() === true, '編集できるタブで実行してください。');
  let initial = await access(build);
  if (!initial) {
    writer();
    // Browsing and verifying a visitor's signature never need a signing
    // key of our own. In particular, first load must not synchronously
    // ask the OS keychain to wrap a private key for IndexedDB.
    const id = 'guest-' + crypto.randomUUID();
    initial = await access(build, prior => {
      writer();
      return prior ? undefined : { schema: atlasVersion, id, tape: [] };
    });
  }
  const guest = !Object.hasOwn(initial,'pair');
  if (guest) requireCard((initial[pendingMigration] && initial.id === 'guest-legacy-' + build) ||
    /^guest-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(initial.id));
  let owner = guest ? {id:initial.id, name:initial[pendingMigration]?'旧署名の記録を保管中':'私の街・未署名', build}
    : { ...await localIdentity(initial.pair, build), build };
  requireCard(initial.id===owner.id && Array.isArray(initial.tape),refresh);
  // One tab can miss appends by another tab, never a change or deletion of
  // the signed prefix it has already seen. This is local continuity, not
  // protection against restoring an entire browser profile from backup.
  let observed = initial.tape;
  let seenFeatures = initial.featureTape ?? [];
  // CryptoKey objects are cloned on each IndexedDB read. Compare their
  // authenticated envelope, not object identity, when closing a write.
  function currentOwner(record) {
    requireCard(record?.id === owner.id && record[pendingMigration] === initial[pendingMigration] &&
      Object.hasOwn(record, 'pair') === Object.hasOwn(initial, 'pair'), refresh);
    if (initial.pair) {
      const a=initial.pair.privateKey, b=record.pair?.privateKey;
      requireCard(b && record.pair.publicKey===owner.key && a.version===b.version &&
        b.publicKey===owner.key && b.build===build && a.nonce===b.nonce && a.sealed===b.sealed,refresh);
    }
  }
  async function checkWriter(record) {
    if (initial.pair) requireCard((await localIdentity(record.pair,build)).id===owner.id,refresh);
  }
  const featureCache=new Map();
  function featureTape(record) {
    const tape=Object.hasOwn(record,'featureTape') ? record.featureTape : [];
    requireCard(Array.isArray(tape) && Array.isArray(seenFeatures) && seenFeatures.length<=tape.length &&
      seenFeatures.every((token,i)=>token===tape[i]),refresh);
    return tape;
  }
  async function features(record,write=false) {
    currentOwner(record);
    if (write) await checkWriter(record);
    const tape=featureTape(record);
    if (write) requireCard(seenFeatures.length===tape.length,refresh);
    const {featureState,rememberFeature,verifyFeature}=await import('./letters-feature.mjs');
    const state=featureState(owner.id);
    for (const token of tape) {
      const event=featureCache.get(token) ?? await verifyFeature(token,build);
      rememberFeature(state,event,token);
      featureCache.set(token,event);
    }
    return state;
  }
  async function updateFeature(action,input=null,expected=null) {
    writer();
    if (action!=='preview') requireCard(!initial[pendingMigration],migration);
    const record=await access(build);
    const state=await features(record,true);
    const {changeFeature}=await import('./letters-feature.mjs');
    const result=await changeFeature(state,owner,initial.pair,action,input,expected);
    if (action==='preview') return result;
    // Commit a received parent and the locally approved successor together.
    // Preserve concurrent drawing changes and reject a changed recovery tip.
    const next=await access(build,current=>{
      writer();
      currentOwner(current);
      const old=featureTape(record), now=featureTape(current);
      requireCard(now.length===old.length && old.every((t,i)=>t===now[i]),refresh);
      current.featureTape=now.concat(result.map(e=>e.token));
      return current;
    });
    seenFeatures=featureTape(next);
    for (const {token,event} of result) featureCache.set(token,event);
    return result.at(-1).event;
  }
  function continues(tape) {
    return Array.isArray(tape) && observed.length <= tape.length &&
      observed.every((entry, i) => entry === tape[i]);
  }
  const cache = new Map();
  async function read(record, write = false) {
    currentOwner(record);
    if (write) await checkWriter(record);
    requireCard(continues(record.tape), refresh);
    if (write) requireCard(record.tape.length === observed.length, refresh);
    const state = { id: owner.id, name: owner.name, latest: new Map(), offers: new Map(), returns:new Map(),
      runs: new Set(), history: [], outgoing: null };
    for (const token of record.tape) {
      const entry = cache.get(token) ?? await verifyLetter(token, build);
      await remember(state, entry, token);
      cache.set(token, entry);
    }
    return state;
  }
  async function snapshot() {
    const record = await access(build);
    const state = await read(record);
    requireCard(continues(record.tape), refresh);
    observed = record.tape;
    const view=project(state);
    if (initial[pendingMigration]) view.legacy=true;
    // A damaged repair journal disables that feature alone. Legacy drawing
    // and speed-only clients do not load the recovery interpreter.
    try {
      if (featureTape(record).length) {
        const {featureView}=await import('./letters-feature.mjs');
        view.feature=featureView(await features(record));
        seenFeatures=featureTape(record);
      }
    } catch { view.feature={error:true}; }
    return view;
  }
  // Called on an explicit adoption or share action, before installing a
  // renderer or entering composition. A guest ID can never sign a card.
  // Promote exactly the tape seen by this tab, preserving all visits.
  async function prepareSigner(migrate) {
    writer();
    requireCard(Boolean(initial[pendingMigration]) === migrate, migrate ? refresh : migration);
    const prior=await access(build);
    await read(prior,true);
    if (initial.pair) return;
    const pair=await newKey(build);
    const identity={...await localIdentity(pair,build),build};
    const next=await access(build,current=>{
      writer();
      currentOwner(current);
      requireCard(current.id===prior.id && !Object.hasOwn(current,'pair') &&
        current.tape.length===prior.tape.length &&
        current.tape.every((entry,i)=>entry===prior.tape[i]),refresh);
      const earlier=featureTape(prior), latest=featureTape(current);
      requireCard(earlier.length===latest.length && earlier.every((entry,i)=>entry===latest[i]),refresh);
      return {...current,id:identity.id,pair};
    });
    initial=next;
    owner=identity;
  }
  async function append(kind, input, evidence = null, hint = null, lineage = null, manifest = null) {
    writer();
    requireCard(!initial[pendingMigration],migration);
    // Take a private, frozen copy before the first await.
    const trial = evidence === null ? null : measurement(evidence);
    const suggestion = transferHint(hint);
    const origin = provenance(lineage);
    const record = await access(build);
    const state = await read(record, true);
    const own = state.latest.get(owner.id);
    const live = own && own.kind !== 'withdraw';
    const source = kind === 'receipt' ? state.latest.get(input) : null;
    function authorize() {
      writer();
      if (kind === 'offer' || kind === 'receipt') {
        if (origin) {
          const earlier=state.offers.get(origin.letter);
          requireCard(kind==='offer' && earlier?.hint && earlier.id!==owner.id,
            '元の便りが撤回または更新されています。');
        }
        requireCard(trial && verified(trial, source?.id ?? null, source?.digest ?? null) === true,
          'この街で描画を比べ、所有者が採用してから共有できます。');
      }
    }
    let token, captured;
    if (kind === 'visit') token = readToken(input);
    else if (kind==='return') {
      const branch=state.offers.get(input);
      requireCard(initial.pair && own?.kind==='offer' && branch?.origin?.letter===own.digest,
        'この街の有効な提案から育った便りが必要です。');
      const {projectReturn}=await import('./letters-return.mjs');
      captured=localStorage.getItem(updateKey);
      requireCard(captured && captured.length<=128*1024,'この街で更新器の評価を済ませてください。');
      const report=await projectReturn(build,own,branch,manifest,JSON.parse(captured));
      const prior=state.returns.get(input);
      if (prior) {
        // Export a second copy of the same signed result, never reissue it.
        writer();
        requireCard(prior.outgoing && JSON.stringify(prior.report)===JSON.stringify(report) &&
          localStorage.getItem(updateKey)===captured,refresh);
        await read(await access(build),true);
        return prior.outgoing;
      }
      token=await issueReturn(owner,initial.pair.privateKey,own,report);
    }
    else {
      requireCard(initial.pair,'先に自分の街の署名鍵を用意してください。');
      if (kind === 'withdraw') requireCard(live, '撤回する便りがありません。');
      else requireCard(!live, 'まず現在の便りを撤回してください。');
      if (kind === 'receipt') requireCard(source?.kind === 'offer' && input !== owner.id, 'この街からの提案がありません。');
      authorize();
      token = await issue(owner, initial.pair.privateKey, (own?.seq ?? 0) + 1, kind,
        kind === 'withdraw' ? own.digest : source?.digest ?? null, trial, suggestion, origin);
    }
    const event = await verifyLetter(token, build);
    requireCard((event.id === owner.id) === (kind !== 'visit'), '自分の街の便りは受け取れません。');
    await remember(state, event, token);
    const commit = () => access(build, current => {
      authorize();
      if (kind==='return') requireCard(localStorage.getItem(updateKey)===captured,refresh);
      currentOwner(current);
      requireCard(current.tape.length === record.tape.length &&
        current.tape.every((entry, i) => entry === record.tape[i]), refresh);
      current.tape.push(token);
      return current;
    });
    // Incoming supersession and the final recheck + commit of an update
    // must be ordered, even though their stores are IDB and localStorage.
    // Without Web Locks this page can exchange cards but has no updater.
    const next = (kind==='visit' || kind==='withdraw') && navigator.locks?.request
      ? await navigator.locks.request(updateKey,commit) : await commit();
    if (continues(next.tape)) observed = next.tape;
    cache.set(token, event);
    return kind === 'visit' ? event : token;
  }
  return Object.freeze({
    get id() {return owner.id;}, get name() {return owner.name;}, snapshot,
    prepareSigner: () => prepareSigner(false), migrateSigner: () => prepareSigner(true),
    previewFeature: token=>updateFeature('preview',token),
    advanceFeature: (digest=null,token=null)=>updateFeature('advance',token,digest),
    recordFeature: (digest,token)=>updateFeature('record',token,digest),
    withdrawFeature: digest=>updateFeature('withdraw',null,digest),
    async exportFeature(expected) {
      writer();
      const {own,outgoing}=await features(await access(build),true);
      requireCard(outgoing && expected===outgoing,refresh);
      if (!own) return outgoing; // A withdrawal is still exportable.
      const {restoreFile}=await import('./letters-recovery.mjs');
      const result=restoreFile(own.program,outgoing,own.reports.at(-1).missing);
      requireCard(result===outgoing && (await features(await access(build),true)).outgoing===result,refresh);
      writer();
      return result;
    },
    async signRecipe(request,author,parent) {
      writer();
      requireCard(initial.pair,'先に自分の街の署名鍵を用意してください。');
      await read(await access(build),true);
      const signed = await issueRecipe(owner,initial.pair.privateKey,request,author,parent);
      writer();
      return signed;
    },
    async signCompiler(root,expected,signal) {
      const {keyFor,lastId,validate}=await import('../compiler/journal.mjs');
      const {packagePath}=await import('../compiler/cards.mjs');
      checkBuild(root);
      checkBuild(expected);
      requireCard(build===bundleGeneration,'現在の配布世代と街の記録が一致しません。');
      const key=keyFor(root,build),raw=localStorage.getItem(key);
      const check=()=>{
        writer();
        signal.throwIfAborted();
        requireCard(initial.pair && raw!==null && raw.length<=1048576 && raw===localStorage.getItem(key),
          '計算工房の状態を確認できません。');
      };
      check();
      const log=await validate(JSON.parse(raw),root,build);
      requireCard(!log.pending && lastId(log)===expected);
      await read(await access(build),true);
      check();
      const text=await packagePath(owner,initial.pair.privateKey,log.rows,signal);
      check();
      return text;
    },
    async signCircuit(depth,signal) {
      writer();
      signal.throwIfAborted();
      requireCard(initial.pair,'先に自分の街の署名鍵を用意してください。');
      await read(await access(build),true);
      writer();
      signal.throwIfAborted();
      const token=await issueCircuit(owner,initial.pair.privateKey,depth);
      signal.throwIfAborted();
      writer();
      return token;
    },
    async signCad(expected,signal) {
      writer();
      requireCard(initial.pair,'先に自分の街の署名鍵を用意してください。');
      const {cadKey,openCad}=await import('./cad-program.mjs');
      const {trialCad}=await import('./cad-window.mjs');
      const {cadReceipt}=await import('./cad-letters.mjs');
      const check=()=>{
        writer();
        signal.throwIfAborted();
        requireCard(expected!==null && localStorage.getItem(cadKey)===expected,
          '共有する図面比較の版が変わりました。');
      };
      check();
      const {current}=openCad(expected);
      const {source,report}=await cadReceipt(current,await trialCad(current,signal));
      await read(await access(build),true);
      check();
      const token=await issueCad(owner,initial.pair.privateKey,source,report);
      check();
      return token;
    },
    visit: text => append('visit', text),
    returnUpdate(digest,manifest) {
      writer();
      requireCard(navigator.locks?.request,'このブラウザでは更新器の同時変更を確認できません。');
      return navigator.locks.request(updateKey,()=>append('return',digest,null,null,null,manifest));
    },
    offer: (trial, hint = null, origin=null) => append('offer', null, trial, hint, origin),
    adopt: (id, trial) => append('receipt', id, trial),
    withdraw: () => append('withdraw')
  });
}
