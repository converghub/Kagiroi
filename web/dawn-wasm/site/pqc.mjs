// Only immutable compiled code is cached. Each call gets its own DisplayOS
// instance without imports, desktop state, program grants or shared memory.
import {bundleConfig} from './assets.mjs';
import {transfer} from './city/updater-transfer.mjs';

const keyBytes=2592, signatureBytes=4627, letterLimit=65536;
const offline=import.meta.url.startsWith('file:') && globalThis.process?.release?.name==='node';
let compiled;

async function loadDisplay(path,expected) {
  // Offline interop tests provide an explicit build object. Neither pages
  // nor Workers can supply a module or override a bundle's identity.
  if (offline) {
    if (!path) throw Error('KAGIROI_DAWN_PQC_WASM に検査する display.wasm を指定してください。');
    const {readFile}=await import('node:fs/promises');
    const bytes=await readFile(path);
    if (expected!==undefined) {
      const {createHash}=await import('node:crypto');
      if (createHash('sha256').update(bytes).digest('hex')!==expected)
        throw Error('配布された display.wasm のハッシュと一致しません。');
    }
    return WebAssembly.compile(bytes);
  }
  // Never enter the updatable loader: checking a signed letter can itself
  // be part of loading that updater. Pin the bundle's original verifier.
  const {display}=await bundleConfig('modules.json');
  const load=transfer(null,{report:()=>{}});
  return load(new URL('./display.wasm',import.meta.url).href,display);
}

function displayModule() {
  // An offline test may have compiled a different module or omitted its pin.
  // Never reuse that result after a CLI binds a package's verifier.
  const path=offline && process.env.KAGIROI_DAWN_PQC_WASM;
  const expected=offline && process.env.KAGIROI_DAWN_PQC_SHA256;
  if (!compiled || compiled.path!==path || compiled.expected!==expected) {
    const entry={path,expected};
    entry.module=loadDisplay(path,expected).catch(error=>{
      if (compiled===entry) compiled=undefined;
      throw error;
    });
    compiled=entry;
  }
  return compiled.module;
}

async function invoke(operation,input,width=0) {
  const {exports:api}=await WebAssembly.instantiate(await displayModule());
  try {
    const address=api.pqc_buffer(input.byteLength)>>>0;
    if (!address) throw Error('検証用メモリを確保できません。');
    new Uint8Array(api.memory.buffer,address,input.byteLength).set(input);
    const result=api[operation]();
    if (!width) return result===1;
    if (result!==width) throw Error('街の便りの鍵または署名を作れません。');
    // Memory may have grown during the call. Export only a detached copy.
    return new Uint8Array(api.memory.buffer,address,width).slice();
  } finally {
    // Wipe the private instance's entire linear memory, including its stack,
    // temporary keys, the transferred request and the returned value.
    new Uint8Array(api.memory.buffer).fill(0);
  }
}

function bytes(value) {
  return value instanceof Uint8Array && value.buffer instanceof ArrayBuffer;
}

async function letter(operation,parts,width) {
  // Snapshot before the first await. No reference to the caller's mutable
  // seed or message should survive a fetch or a compilation.
  const input=new Uint8Array(parts.reduce((n,row)=>n+row.byteLength,0));
  try {
    let at=0;
    for (const part of parts) {
      input.set(part,at);
      at+=part.byteLength;
    }
    return await invoke(operation,input,width);
  } finally {
    input.fill(0);
  }
}

export async function pqKey(seed) {
  if (!bytes(seed) || seed.byteLength!==32) throw Error('街の便りのシードは32バイトです。');
  return letter('pqc_letter_key',[seed],keyBytes);
}

export async function pqSign(seed,message) {
  if (!bytes(seed) || seed.byteLength!==32 || !bytes(message) || message.byteLength>letterLimit)
    throw Error('街の便りのシードまたは本文の長さが不正です。');
  return letter('pqc_letter_sign',[seed,message],signatureBytes);
}

export async function pqVerify(key,message,signature) {
  if (!bytes(key) || key.byteLength!==keyBytes || !bytes(signature) || signature.byteLength!==signatureBytes ||
      !bytes(message) || message.byteLength>letterLimit) return false;
  return letter('pqc_letter_verify',[key,signature,message]);
}

// Called with the inspector's private snapshot. There is no KEX signing API.
export async function pqInspectKex(image) {
  if (!bytes(image) || image.byteLength<104 || image.byteLength>32*1024*1024) return false;
  return invoke('pqc_inspect_kex',image);
}
