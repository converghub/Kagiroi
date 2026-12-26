// A plan can only choose between two representations already in the content-addressed
// bundle. It never supplies a URL, digest, executable code or an instance.
export const original = Object.freeze({ v: 1, rawBelow: 0, retry: false, reuse: false });

export function validPlan(p) {
  return p?.v === 1 && Object.keys(p).length === 4 &&
    Number.isInteger(p.rawBelow) && p.rawBelow >= 0 && p.rawBelow <= 262144 &&
    typeof p.retry === 'boolean' && typeof p.reuse === 'boolean' && (!p.reuse || p.retry);
}

function check(record) {
  if (typeof record?.integrity !== 'string' || !/^sha256-[A-Za-z0-9+/]{43}=$/.test(record.integrity) ||
      !Number.isSafeInteger(record.size) || record.size <= 0)
    throw Error('実行ファイルのダイジェストまたは長さが不正です。');
}

function mismatch() {
  const error = Error('実行ファイルの長さかダイジェストが一致しません。');
  error.code = 'integrity';
  return error;
}

async function timed(report, step, action) {
  const start = performance.now();
  try { return await action(); }
  finally { report(step, performance.now() - start); }
}

// A browser may reject a non-2xx body at SRI before exposing its status.
// Retry only an observed availability failure. Never treat an opaque failure,
// damaged bytes, HTTP 403, an invalid module or a redirect as unavailability.
const unavailable = new Set([404, 410, 502, 503, 504]);
async function request(url, record, canRecover, send) {
  const options = { cache: 'force-cache', redirect: 'error', integrity: record.integrity };
  let response;
  try {
    response = await send(url, options);
  } catch (error) {
    if (!canRecover || error.name !== 'TypeError') throw error;
    const probe = await send(url, { method: 'HEAD', cache: 'no-store', redirect: 'error' });
    if (unavailable.has(probe.status)) return null;
    throw error;
  }
  if (response.ok) return response;
  if (canRecover && unavailable.has(response.status)) return null;
  throw Error('実行ファイルを取得できません。');
}

async function readVerified(url, record, packed, canRecover, send, report, memo) {
  const response = await timed(report, 'fetch', () => request(
    packed ? url + '.pack' : url, packed ? record.gzip : record, canRecover, send
  ));
  if (!response) return null;
  // Only after the browser has rechecked the exact representation with SRI.
  // Reuse an immutable module whose compressed and expanded identities both
  // match. The original load independently checked the expanded SHA-256.
  const key = memo && JSON.stringify([url, record.size, record.integrity,
    record.gzip?.size, record.gzip?.integrity]);
  const hit = memo?.entry?.key === key ? memo.entry : null;
  if (hit) {
    // A raw response passed SRI for the executable itself. For a new
    // compressed form, verify expansion to that same executable as well.
    // Capture the entry before awaiting: another load can replace the slot.
    if (packed && !hit.expanded) {
      await expand(response, packed, record, report);
      hit.expanded = true;
    } else {
      await response.body?.cancel();
    }
    return hit.module;
  }
  const module = await compile(response, packed, record, report);
  if (memo) memo.entry = { key, module, expanded: Boolean(packed) };
  return module;
}

async function expand(response, decoder, record, report) {
  return timed(report, 'verify', async () => {
    const stream = response.body.pipeThrough(decoder());
    const data = await new Response(stream).arrayBuffer();
    if (data.byteLength !== record.size) throw mismatch();
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', data));
    if ('sha256-' + btoa(String.fromCharCode(...hash)) !== record.integrity) throw mismatch();
    return data;
  });
}

async function compile(response, packed, record, report) {
  if (!packed) return timed(report, 'compile', () => WebAssembly.compileStreaming(response));
  const bytes = await expand(response, packed, record, report);
  return timed(report, 'compile', () => WebAssembly.compile(bytes));
}

// A session can remember exactly one verified immutable module. It cannot
// accept a module supplied by a caller, nor preserve an instance or memory.
export function transferSession() {
  const slot = {};
  return (program, settings) => bind(program, settings, slot);
}

export function transfer(program, settings) {
  return transferSession()(program, settings);
}

function bind(program, { send = fetch, report, observed = () => {}, recovered = () => {}, routes = new Map() }, last) {
  // Detect gzip support once per session. Keep the first stream for the
  // actual expansion and do not allocate one for each raw or repeated load.
  function gzipDecoder() {
    if (last.decoder === undefined) {
      try {
        let ready = new DecompressionStream('gzip');
        last.decoder = () => {
          const stream = ready ?? new DecompressionStream('gzip');
          ready = null;
          return stream;
        };
      } catch { last.decoder = null; }
    }
    return last.decoder;
  }
  return async (url, record) => {
    check(record);
    const gzip = record.gzip && typeof DecompressionStream === 'function';
    if (gzip) check(record.gzip);
    // Persist only the last working representation of this exact digest,
    // never an executable, a URL or a claim that the data is trusted.
    const known = routes.get(record.integrity);
    const flags = program ? program.api.route(record.size, known === undefined ? -1 : Number(known)) : 1;
    const packed = (flags & 1) && gzip ? gzipDecoder() : null;
    const memo = (flags & 4) ? last : null;
    const mod = await readVerified(url, record, packed, gzip && last.decoder!==null && (flags & 2), send, report, memo);
    if (mod) { observed(Boolean(packed)); return mod; }
    const alternative = packed ? null : gzipDecoder();
    if (!packed && !alternative) throw Error('圧縮版を展開できません。');
    // Count recovery once, not as both a repair and nested wait samples.
    const restored = await timed((stage, ms) => { report(stage, ms); recovered(ms); }, 'restore',
      () => readVerified(url, record, alternative, false, send, () => {}, memo));
    observed(!packed);
    if (flags & 4) routes.set(record.integrity, !packed);
    return restored;
  };
}
