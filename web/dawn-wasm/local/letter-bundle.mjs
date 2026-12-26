// Offline CLI entry points trust the generation supplied by the caller.
// Never import JavaScript or select a verifier through the city's updater.
import {createHash} from 'node:crypto';
import {constants as fs} from 'node:fs';
import {open,realpath} from 'node:fs/promises';
import {basename,dirname,join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {checkBuild,requireCard} from '../site/city/letters-wire.mjs';

const defaultRoot=fileURLToPath(new URL('../../../out/wasm/dawn/',import.meta.url));
const digest=bytes=>createHash('sha256').update(bytes).digest('hex');
const json=bytes=>JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(bytes));

export async function bounded(path,limit) {
  const file=await open(path,fs.O_RDONLY|fs.O_NOFOLLOW|fs.O_NONBLOCK);
  try {
    const info=await file.stat();
    requireCard(info.isFile() && info.size>0 && info.size<=limit);
    const data=Buffer.alloc(info.size+1);
    let offset=0;
    while (offset<data.length) {
      const {bytesRead}=await file.read(data,offset,data.length-offset,null);
      if (!bytesRead) break;
      offset+=bytesRead;
    }
    requireCard(offset===info.size);
    return data.subarray(0,offset);
  } finally {await file.close();}
}

export async function bindLetterBundle(build,directory) {
  checkBuild(build);
  const supplied=process.env.KAGIROI_DAWN_PQC_WASM;
  const parent=supplied && dirname(resolve(supplied));
  // Keep the original generation-only CLI. A matching explicit bundle
  // can also be used outside out/wasm/dawn without downloading anything.
  const folder=resolve(directory ?? (parent && basename(parent)===build?parent:join(defaultRoot,build)));
  requireCard(basename(folder)===build && basename(await realpath(folder))===build,
    '指定された配布世代とディレクトリが違います。');
  const index=await bounded(join(folder,'assets.json'),4<<20);
  requireCard(digest(index)===build,'配布世代のハッシュが違います。');
  const assets=json(index);
  const record=await bounded(join(folder,'modules.json'),4<<20);
  requireCard(digest(record)===assets['modules.json'],'モジュール一覧のハッシュが違います。');
  const manifest=json(record);
  const wasm=join(folder,'display.wasm');
  const image=await bounded(wasm,16<<20);
  const hash=digest(image);
  requireCard(hash===assets['display.wasm'] && manifest.display?.size===image.length &&
    manifest.display.integrity==='sha256-'+Buffer.from(hash,'hex').toString('base64'),
    '配布された display.wasm のハッシュまたは長さが違います。');
  const expected=process.env.KAGIROI_DAWN_PQC_SHA256;
  requireCard(expected===undefined || expected===hash,'指定された display.wasm のハッシュと一致しません。');
  if (supplied!==undefined && resolve(supplied)!==wasm)
    requireCard(digest(await bounded(supplied,16<<20))===hash,'指定された display.wasm は配布原本と違います。');
  // pqc.mjs checks the digest again on the exact bytes it compiles.
  process.env.KAGIROI_DAWN_PQC_WASM=supplied ?? wasm;
  process.env.KAGIROI_DAWN_PQC_SHA256=hash;
  return {manifest,displaySHA256:hash};
}
