import {identify,limit} from './format.mjs';
import {digest} from '../cpp/sdk.mjs';
import {pqInspectKex} from '../pqc.mjs';

// IOOS verifies the wire layout, embedded SHA-256 and ML-DSA-87 development
// signature. Only content identities escape; this path cannot install or run.
export async function inspectKex(image) {
  const invalid=()=>{ throw Error('KEX の配置、ダイジェスト、開発署名を照合できません。'); };
  if (!(image instanceof Uint8Array) || !(image.buffer instanceof ArrayBuffer) ||
      image.byteLength<104 || image.byteLength>limit) invalid();
  const bytes=new Uint8Array(image);
  if (identify(bytes).route!=='inspect') invalid();
  const header=new DataView(bytes.buffer);
  const word=p=>header.getUint32(p,true);
  const descriptor=word(88), end=word(92);
  if (descriptor<104 || end!==descriptor+44 || end+4627!==bytes.length || word(96)!==4627 ||
      word(descriptor)!==1 || word(descriptor+4)!==descriptor+12 || word(descriptor+8)!==32) invalid();
  if (!await pqInspectKex(bytes)) invalid();
  // The image digest covers the descriptor as well. The signature and CAS
  // cover that same prefix followed by the embedded 32-byte digest.
  const signed=Array.from(bytes.subarray(end-32,end),b=>b.toString(16).padStart(2,'0')).join('');
  const [cas,file]=await Promise.all([digest(bytes.subarray(0,end)),digest(bytes)]);
  return {signed,cas,file,executed:false};
}
