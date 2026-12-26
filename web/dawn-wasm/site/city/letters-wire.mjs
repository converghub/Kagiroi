import { pqKey, pqSign, pqVerify } from '../pqc.mjs';
import { draftFormula, portableRequest } from './craft-program.mjs';

// Only fixed, declarative recipes travel. A signature binds a report to a
// pseudonym, not a person, an OS identity or proof of speed on a remote device.
const version = 'kagiroi.city.v2';
const descendant = 'kagiroi.city.descendant.v2';
const returned = 'kagiroi.city.updater-return.v2';
// ML-DSA-87 keys (2592 bytes) and signatures (4627 bytes) take 3456
// and 6170 unpadded base64url characters. Keep a bounded payload and
// allow an additional 2 KiB only for wrapping a card in a local URL.
export const tokenLimit = 13 * 1024;
export const urlLimit = tokenLimit + 2048;
const keyChars = 3456;
const keyVersion = 'kagiroi.city.ml-dsa-87.v2';
const keyError = '手元の署名鍵を確認できません。';
const enc = new TextEncoder();
const dec = new TextDecoder('utf-8', { fatal: true });

export function requireCard(ok, message = '街の便りの形式が違います。') {
  if (!ok) throw Error(message);
}

function base64(bytes) {
  return btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
}
function decode(text) {
  requireCard(typeof text === 'string' && /^[a-zA-Z0-9_-]+$/.test(text));
  const bytes = Uint8Array.from(atob(text.replaceAll('-', '+').replaceAll('_', '/')), c => c.charCodeAt(0));
  requireCard(base64(bytes) === text);
  return bytes;
}
async function digest(bytes) {
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  return Array.from(hash, b => b.toString(16).padStart(2, '0')).join('');
}
export function checkBuild(build) {
  requireCard(typeof build === 'string' && /^[a-f0-9]{64}$/.test(build), '配布世代を照合できません。');
}
function fields(value, names) {
  requireCard(value && Object.getPrototypeOf(value) === Object.prototype &&
    Object.keys(value).length === names.length && names.every(name => Object.hasOwn(value, name)));
}

// Project into a new value. Never serialize arbitrary properties of a task,
// file, resident or conversation, even if supplied by the local caller.
// A report without a verdict claims the saving that its numbers show. One that
// could not confirm a saving in both orders must say so, and carries the
// measured times as they are, even when the second is not the shorter one.
export function measurement(value) {
  const verdict = value && Object.hasOwn(value, 'faster') ? ['faster'] : [];
  fields(value, ['run', 'plan', 'author', 'before', 'after', 'samples', 'pixels', ...verdict]);
  const { run, plan, author, before, after, samples, pixels, faster } = value;
  requireCard(typeof run === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(run));
  requireCard([1, 2, 3].includes(plan) && ['owner', 'resident', 'local-model', 'guest'].includes(author));
  requireCard([before, after].every(ms => Number.isFinite(ms) && ms >= 0 && ms <= 60000) &&
    Number.isInteger(samples) && samples >= 1 && samples <= 4096 && pixels === true,
    '全画素が一致した記録が必要です。');
  requireCard(faster === false || (faster === undefined && before > after && after > 0),
    '短縮を確認していない記録には、その印が必要です。');
  return Object.freeze({ run, plan, author, before, after, samples, pixels, ...(faster === false ? { faster } : {}) });
}
export function transferHint(value) {
  if (value === null) return null;
  fields(value, ['v', 'rawBelow', 'retry', 'reuse']);
  const { v, rawBelow, retry, reuse } = value;
  requireCard(v === 1 && Number.isInteger(rawBelow) && rawBelow >= 0 && rawBelow <= 262144 &&
    typeof retry === 'boolean' && typeof reuse === 'boolean' && (!reuse || retry));
  return Object.freeze({ v, rawBelow, retry, reuse });
}
export function provenance(value) {
  if (value===null) return null;
  fields(value,['letter','parent','child']);
  const {letter,parent,child}=value;
  for (const hash of [letter,parent,child]) requireCard(typeof hash==='string' && /^[a-f0-9]{64}$/.test(hash));
  requireCard(new Set([letter,parent,child]).size===3);
  return Object.freeze({letter,parent,child});
}

// A return is a report about one already approved local update. It is not
// an offer, does not advance a city's offer sequence and carries no plan.
function orders(value) {
  requireCard(Array.isArray(value) && value.length===2);
  return Object.freeze(value.map(pair=>{
    requireCard(Array.isArray(pair) && pair.length===2 &&
      pair.every(n=>Number.isSafeInteger(n) && n>=0 && n<=600000000));
    return Object.freeze([...pair]);
  }));
}

function returnReport(value) {
  fields(value,['branch','previous','generation','parent','result','tasks','generate','deliver']);
  const {branch,previous,generation,parent,result,tasks}=value;
  for (const hash of [branch,parent,result]) checkBuild(hash);
  requireCard(parent!==result && Number.isSafeInteger(previous) && previous>0 &&
    Number.isSafeInteger(generation) && generation>previous);
  requireCard(Array.isArray(tasks) && tasks.length===4 && new Set(tasks).size===4 &&
    tasks.every(x=>typeof x==='string' && /^sha256-[A-Za-z0-9+/]{43}=$/.test(x)));
  const generate=orders(value.generate), deliver=orders(value.deliver);
  return Object.freeze({branch,previous,generation,parent,result,
    tasks:Object.freeze([...tasks]),generate,deliver});
}

function normalize([tag, build, key, seq, kind, parent, trial, hint, origin]) {
  requireCard(Number.isSafeInteger(seq) && seq > 0);
  checkBuild(build);
  requireCard(typeof key === 'string' && key.length === keyChars);
  if (tag===returned) {
    checkBuild(parent);
    requireCard(kind==='return' && seq%2===1);
    return [tag,build,key,seq,kind,parent,returnReport(trial)];
  }
  requireCard(tag === version || tag===descendant);
  requireCard(['offer', 'receipt', 'withdraw'].includes(kind));
  requireCard(kind === 'offer' ? parent === null : typeof parent === 'string' && /^[a-f0-9]{64}$/.test(parent));
  const retired = kind === 'withdraw';
  requireCard(retired === (seq % 2 === 0));
  requireCard((!retired || trial === null) && (kind === 'offer' || hint === null));
  const body=[tag, build, key, seq, kind, parent, retired ? null : measurement(trial), transferHint(hint)];
  if (tag===descendant) {
    requireCard(kind==='offer' && hint!==null && origin!=null);
    body.push(provenance(origin));
  } else requireCard(origin===undefined);
  return body;
}
async function identity(point) {
  const id = await digest(point);
  const a = ['空', '星', '月', '雪', '霧', '風', '光', '宵'];
  const b = ['岬', '凪', '海', '野', '港', '庭', '舟', '森'];
  const seed = parseInt(id.slice(0, 2), 16);
  return { id, name: a[seed % 8] + b[(seed >> 3) % 8] + '・' + id.slice(2, 6).toUpperCase() };
}
// The AES key stays in the browser's key store. This protects the seed
// at rest, not against malicious code already executing on this origin.
function protection(iv, build, publicKey) {
  const aad = [keyVersion, 'Kagiroi.Dawn.CityLetter.v2', build, publicKey];
  return { name: 'AES-GCM', iv, tagLength: 128, additionalData: enc.encode(JSON.stringify(aad)) };
}

// A standalone workshop can issue ephemeral keys. An atlas always binds
// its key to a specific build when creating, reopening and signing.
export async function newKey(build = null) {
  if (build !== null) checkBuild(build);
  const wrappingKey = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const seed = crypto.getRandomValues(new Uint8Array(32));
  try {
    const publicKey = base64(await pqKey(seed));
    const ciphertext = await crypto.subtle.encrypt(protection(iv, build, publicKey), wrappingKey, seed);
    const privateKey = { version: keyVersion, build, publicKey, wrappingKey, nonce: base64(iv),
      sealed: base64(new Uint8Array(ciphertext)) };
    return Object.freeze({ publicKey, privateKey: Object.freeze(privateKey) });
  } finally {
    seed.fill(0);
  }
}

async function withSeed(privateKey, expected, build, use) {
  fields(privateKey, ['version', 'build', 'publicKey', 'wrappingKey', 'nonce', 'sealed']);
  const { version, publicKey, wrappingKey: key, nonce, sealed } = privateKey;
  requireCard(version === keyVersion && privateKey.build === build &&
    typeof publicKey === 'string' && publicKey.length === keyChars && publicKey === expected &&
    typeof nonce === 'string' && nonce.length === 16 && typeof sealed === 'string' && sealed.length === 64 &&
    key instanceof CryptoKey && key.type === 'secret' && key.extractable === false &&
    key.algorithm.name === 'AES-GCM' && key.algorithm.length === 256 && key.usages.length === 2 &&
    key.usages.includes('encrypt') && key.usages.includes('decrypt'), keyError);
  if (build !== null) checkBuild(build);
  let seed;
  try {
    seed = new Uint8Array(await crypto.subtle.decrypt(protection(decode(nonce), build, publicKey), key, decode(sealed)));
    requireCard(seed.length === 32 && base64(await pqKey(seed)) === publicKey, keyError);
    return await use(seed);
  } catch {
    throw Error(keyError);
  } finally {
    seed?.fill(0);
  }
}

export async function localIdentity(pair, build = pair?.privateKey?.build) {
  fields(pair, ['publicKey', 'privateKey']);
  const { publicKey, privateKey } = pair;
  await withSeed(privateKey, publicKey, build, () => {});
  return { ...await identity(decode(publicKey)), key: publicKey };
}
export async function issue(owner, privateKey, seq, kind, parent, trial, hint, origin=null) {
  const body = normalize([origin===null?version:descendant, owner.build, owner.key, seq, kind,
    parent, trial, hint, origin??undefined]);
  return sign(body,privateKey,owner.id);
}

export async function issueReturn(owner, privateKey, source, report) {
  requireCard(source.id===owner.id && source.kind==='offer');
  const body=normalize([returned,owner.build,owner.key,source.seq,'return',source.digest,report]);
  return sign(body,privateKey,owner.id);
}

async function sign(body,privateKey,expectedId) {
  const bytes = enc.encode(JSON.stringify(body));
  const offset = body[0] === 'kagiroi.city.recovery.v2' ? 2 : 1;
  const build = privateKey?.build === null ? null : body[offset];
  requireCard(await digest(decode(body[offset+1])) === expectedId, keyError);
  const signature = await withSeed(privateKey, body[offset+1], build, seed => pqSign(seed, bytes));
  return readToken(base64(bytes) + '.' + base64(signature));
}

async function authenticate(raw, bytes, sig, message) {
  const key = decode(raw), signature = decode(sig);
  requireCard(key.length === 2592 && signature.length === 4627 &&
    await pqVerify(key, bytes, signature), message);
  return key;
}

// This separate domain cannot authorize a display adoption or a withdrawal.
function recipeBody(build,key,request,author,parent) {
  checkBuild(build);
  requireCard(typeof key === 'string' && key.length === keyChars &&
    ['owner','resident','assisted'].includes(author) &&
    (author!=='assisted' || draftFormula(request)===request) &&
    (parent === null || typeof parent==='string' && /^[a-f0-9]{64}$/.test(parent)));
  return ['kagiroi.city.recipe.v2',build,key,portableRequest(request),author,parent];
}

export async function issueRecipe(owner,privateKey,request,author,parent) {
  return sign(recipeBody(owner.build,owner.key,request,author,parent),privateKey,owner.id);
}

async function toolEnvelope(token,build,body) {
  requireCard(readToken(token)===token);
  const [data,sig]=token.split('.');
  const bytes=decode(data);
  const [,generation,raw,...payload]=JSON.parse(dec.decode(bytes));
  const canonical=body(generation,raw,...payload);
  requireCard(base64(enc.encode(JSON.stringify(canonical)))===data);
  const point=await authenticate(raw,bytes,sig,'道具の署名を確認できません。');
  requireCard(generation===build,'道具と街の配布世代が違います。');
  return [{...await identity(point),digest:await digest(bytes)},...canonical.slice(3)];
}

export async function verifyRecipe(token,build) {
  const [city,request,author,parent]=await toolEnvelope(token,build,recipeBody);
  return Object.freeze({...city,request,author,parent});
}

// Separate from calculation recipes, permission records and the display
// journal. 15 shape masks x 3 change selectors x 4 colours. No strings
// from the request or the selected drawings are part of the language.
function cadBody(build,key,source,report) {
  checkBuild(build);
  requireCard(typeof key==='string' && key.length===keyChars &&
    Array.isArray(source) && source.length===3 && Array.isArray(report) && report.length===5);
  const [mask,delta,ink]=source, [module,output,same,added,removed]=report;
  const between=(n,lo,hi)=>Number.isSafeInteger(n) && n>=lo && n<=hi && !Object.is(n,-0);
  requireCard(between(mask,1,15) && between(delta,0,2) && between(ink,0,3));
  for(const hash of [module,output]) checkBuild(hash);
  requireCard(between(same,1,20) && between(added,0,7) && between(removed,0,7)
    && (added===0)===(delta===2) && (removed===0)===(delta===1));
  return ['kagiroi.city.dxf-comparison.v2',build,key,
    Object.freeze([mask,delta,ink]),Object.freeze([module,output,same,added,removed])];
}

export function issueCad(owner,privateKey,source,report) {
  return sign(cadBody(owner.build,owner.key,source,report),privateKey,owner.id);
}

// This verifies the origin and the claim only. The workshop must compile
// the recipe and reproduce the signed sample before offering installation.
export async function cadEnvelope(token,build) {
  const [city,source,report]=await toolEnvelope(token,build,cadBody);
  return Object.freeze({...city,source,report});
}

// One course of a reproducible transformation. Sites are referred to by
// module, function, strategy, width, first byte and occurrence count.
// No instructions, user strings, timing, requests, files, addresses
// from live memory, or boot identifiers occur in this language.
function compilerBody(build,key,route,source,report) {
  checkBuild(build);
  const row=(xs,n)=>Array.isArray(xs) && xs.length===n;
  const int=(v,lo,hi)=>Number.isSafeInteger(v) && !Object.is(v,-0) && v>=lo && v<=hi;
  requireCard(typeof key==='string' && key.length===keyChars && row(route,4) &&
    row(source,3) && row(report,6));
  const [n,total,tip,previous]=route, [parent,id,edits]=source;
  for (const hash of [tip,parent,id]) checkBuild(hash);
  requireCard(int(total,1,16) && int(n,1,total) && parent!==id && parent!==tip &&
    (id===tip)===(n===total));
  if (n===1) requireCard(previous===null);
  else checkBuild(previous);
  requireCard(Array.isArray(edits) && int(edits.length,1,8));
  let last=-1;
  const fixed=edits.map(edit=>{
    requireCard(row(edit,6));
    const [module,index,kind,width,first,count]=edit;
    requireCard(int(module,0,1) && int(index,0,65535) && int(kind,0,3) &&
      int(width,3,264) && int(first,1,524287) && int(count,2,65535));
    const slot=module*65536+index;
    requireCard(slot>last);
    last=slot;
    return Object.freeze([module,index,kind,width,first,count]);
  });
  const [before,k,o,after,newK,newO]=report;
  requireCard(report.every(v=>int(v,1,1000000000)) && before<=1048576 && before>after &&
    k>=newK && o>=newO && k+o>newK+newO && k+o<=1000000000);
  const version=fixed.some(edit=>edit[2]===3)?'kagiroi.city.compiler-step.v4':'kagiroi.city.compiler-step.v3';
  return [version,build,key,Object.freeze([n,total,tip,previous]),
    Object.freeze([parent,id,Object.freeze(fixed)]),Object.freeze([before,k,o,after,newK,newO])];
}

export async function issueCompiler(owner,privateKey,route,source,report) {
  const body=compilerBody(owner.build,owner.key,route,source,report);
  const token=await sign(body,privateKey,owner.id);
  requireCard(token===readToken(token));
  return token;
}

export async function compilerEnvelope(token,build) {
  const [city,route,source,report]=await toolEnvelope(token,build,compilerBody);
  return Object.freeze({...city,route,source,report});
}

// This type contains only one of the finite KGLS3 circuits, a fixed
// challenge and its measurements. Only the issuer's count is accepted.
// A private document and its digest can never be inputs to signing.
function circuitBody(build,key,source,report) {
  checkBuild(build);
  requireCard(typeof key==='string' && key.length===keyChars && Array.isArray(source) && source.length===2
    && source.every(s=>typeof s==='string') && /^(?:[a-f0-9]{2}){8,32}$/.test(source[0])
    && /^(?:[a-f0-9]{4}){1,224}$/.test(source[1]));
  requireCard(Array.isArray(report) && report.length===6 && report[0]===255 && report.slice(1,5)
    .every(v=>Number.isSafeInteger(v) && v>=0 && v<=255 && !Object.is(v,-0)));
  checkBuild(report[5]);
  return ['kagiroi.city.note-circuit.v2',build,key,Object.freeze([...source]),Object.freeze([...report])];
}

export async function issueCircuit(owner,privateKey,depth) {
  const {circuitReceipt}=await import('./recovery-note.mjs');
  const {source,evidence}=await circuitReceipt(depth);
  return sign(circuitBody(owner.build,owner.key,source,evidence),privateKey,owner.id);
}

export async function openCircuit(token,build) {
  const [city,source,report]=await toolEnvelope(token,build,circuitBody);
  const depth=source[0].length/2;
  const {circuitReceipt}=await import('./recovery-note.mjs');
  const local=await circuitReceipt(depth);
  requireCard(JSON.stringify([source,report])===JSON.stringify([local.source,local.evidence]),
    'この街で再現した復元回路と欠損試験の結果が違います。');
  return Object.freeze({...city,depth,source,report});
}

// What an address passes on: a letter after #city/, a tool after #city/tool/.
// Text that is too long for a token stays too long, so that it is refused.
export function linkedToken(hash, route) {
  return hash.slice(route.length, route.length + tokenLimit + 1);
}
// No network request: even a pasted URL contributes only its fragment.
export function readToken(input) {
  requireCard(typeof input === 'string' && input.length <= urlLimit);
  const text = input.trim();
  const hash = text.indexOf('#');
  const token = hash < 0 ? text : text.slice(hash + 6);
  requireCard(hash < 0 || text.startsWith('#city/', hash));
  requireCard(token.length <= tokenLimit && /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]{6170}$/.test(token));
  return token;
}
export async function verifyLetter(token, build) {
  try {
    requireCard(readToken(token) === token);
    const [data, sig] = token.split('.');
    const bytes = decode(data);
    const body = normalize(JSON.parse(dec.decode(bytes)));
    // One spelling covers the signed object. Extra keys, duplicate JSON
    // names, extra rows, alternative number encodings and BOMs all fail.
    requireCard(base64(enc.encode(JSON.stringify(body))) === data);
    const [, generation, raw, seq, kind, parent, trial, hint, origin=null] = body;
    const point = await authenticate(raw, bytes, sig, '便りの署名が一致しません。');
    requireCard(generation === build, '別の版の便りです。「別の版の記録を読む」で提案を確認できます。');
    // Bind the canonical signed content, independently of the signature bytes.
    if (kind==='return') return Object.freeze({ ...await identity(point), seq, kind, parent,
      report:trial, digest:await digest(bytes) });
    return Object.freeze({ ...await identity(point), seq, kind, parent, trial, hint, origin,
      plan: trial?.plan ?? null, digest: await digest(bytes) });
  } catch (error) {
    if (error.constructor === Error) throw error;
    throw Error('街の便りを照合できません。');
  }
}

// The visited descendant has already been verified on replay of the atlas.
// The second letter is supplied independently and never added to the tape.
// Two matching programs tell us nothing about remote speed or adoption.
export async function compareLineage(visited, input, build) {
  const prior=await verifyLetter(readToken(input),build);
  return linkedPrograms(prior,visited);
}

export async function linkedPrograms(prior,visited) {
  requireCard(visited?.kind==='offer' && visited.origin && visited.hint);
  const {letter,parent,child}=visited.origin;
  requireCard(prior.kind==='offer' && prior.hint && prior.digest===letter &&
    prior.id!==visited.id && prior.trial.run!==visited.trial.run,
    '別の街で測定した元の便りが必要です。');
  const {matchingWidth}=await import('./updater-builder.mjs');
  const parentWidth=await matchingWidth(prior.hint,parent);
  const childWidth=await matchingWidth(visited.hint,child);
  requireCard(childWidth,'後継の更新器を再現できませんでした。');
  requireCard(parentWidth,'元の便りの設定から親の更新器を再現できませんでした。途中に別の世代がある場合もあります。');
  return Object.freeze({name:prior.name,parentWidth,childWidth});
}

// Callers supply three independently verified cards from the same build.
// Width is chosen locally, so reproduce the programs at both ends.
export async function checkReturn(source,branch,event) {
  requireCard(event?.kind==='return' && source?.kind==='offer' && branch?.kind==='offer' &&
    source.id===event.id && source.seq===event.seq && source.digest===event.parent &&
    event.report.branch===branch.digest && source.trial.samples===132 && branch.trial.samples===132,
    '往復報告の署名、元の提案または派生した便りが一致しません。');
  const pair=await linkedPrograms(source,branch);
  requireCard(JSON.stringify(source.hint)!==JSON.stringify(branch.hint),
    '元の街に戻せる転送設定の変更がありません。');
  const {matchingWidth}=await import('./updater-builder.mjs');
  const before=await matchingWidth(source.hint,event.report.parent);
  const after=await matchingWidth(branch.hint,event.report.result);
  requireCard(before && after,'元の街の更新器を再現できませんでした。');
  return {...pair,before,after};
}

// Deliberately not a visit. The signature authenticates a claim, not
// continued availability. No key, authority, hint or trial can enter the
// current atlas or updater through this projection.
export async function historicalOffer(input, current) {
  checkBuild(current);
  const token=readToken(input);
  let build;
  try { build=JSON.parse(dec.decode(decode(token.split('.')[0])))[1]; }
  catch { throw Error('便りの形式を確認してください。'); }
  checkBuild(build);
  const card=await verifyLetter(token,build);
  requireCard(build!==current,'この版の便りは「署名を確認して訪問」から開けます。');
  requireCard(card.kind==='offer','別の版から読めるのは描画の提案だけです。');
  const {name,digest,seq,plan,trial:{before,after,samples,faster}}=card;
  return Object.freeze({name,digest,build,seq,plan,before,after,samples,...(faster===false?{faster}:{})});
}

// Recovery tickets have their own domain and sequence. They never carry
// display trials, executable source, a transfer setting, an address or a note.
function featureBody([tag,objective,build,key,seq,kind,parent,program,reports,origin]) {
  requireCard(tag==='kagiroi.city.recovery.v2' && objective==='new_feature');
  checkBuild(build);
  requireCard(typeof key==='string' && key.length===keyChars && Number.isSafeInteger(seq) && seq>0);
  requireCard(['proposal','extension','result','withdraw'].includes(kind));
  if (kind==='proposal') requireCard(parent===null && origin===null);
  else { checkBuild(parent); checkBuild(origin); }
  requireCard(typeof program==='string' && /^KGS3FX1:(?:[a-f0-9]{2}){1,8}$/.test(program));
  const n=(program.length-'KGS3FX1:'.length)/2;
  requireCard(kind==='withdraw' || kind===(n===1?'proposal':n%2?'result':'extension'));
  requireCard(Array.isArray(reports) && reports.length===(kind==='withdraw'?0:Math.min(n,2)));
  const trials=reports.map(item=>{
    fields(item,['challenge','missing','before','after','result']);
    const {challenge,missing,before,after,result}=item;
    requireCard(typeof challenge==='string' && /^[a-f0-9]{32}$/.test(challenge) &&
      Number.isInteger(missing) && missing>0 && missing<=255);
    for (const digest of [before,after,result]) checkBuild(digest);
    return Object.freeze({challenge,missing,before,after,result});
  });
  requireCard(new Set(trials.map(t=>t.challenge)).size===trials.length);
  return [tag,objective,build,key,seq,kind,parent,program,Object.freeze(trials),origin];
}

export function issueFeature(owner,privateKey,seq,kind,parent,program,reports,origin) {
  return sign(featureBody(['kagiroi.city.recovery.v2','new_feature',owner.build,owner.key,seq,
    kind,parent,program,reports,origin]),privateKey,owner.id);
}

// Authenticity only. The receiver must still reproduce the reports and
// resolve the exact signed parent in the local exchange before adoption.
export async function featureEnvelope(token,build) {
  requireCard(readToken(token)===token);
  const [data,sig]=token.split('.');
  const bytes=decode(data);
  const body=featureBody(JSON.parse(dec.decode(bytes)));
  requireCard(base64(enc.encode(JSON.stringify(body)))===data);
  const [,,generation,raw,seq,kind,parent,program,reports,origin]=body;
  const point=await authenticate(raw,bytes,sig,'復元手順の署名が一致しません。');
  requireCard(generation===build,'復元手順と街の配布世代が違います。');
  const hash=await digest(bytes);
  return Object.freeze({...await identity(point),seq,kind,parent,program,reports,
    step:(program.length-'KGS3FX1:'.length)/2,origin:origin ?? hash,digest:hash});
}
