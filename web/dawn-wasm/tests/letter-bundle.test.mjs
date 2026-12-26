// Exercise the actual compiled verifier; no emulated signing or verification.
import assert from 'node:assert/strict';
import {writeFile,rename,symlink} from 'node:fs/promises';
import {join} from 'node:path';
import test from 'node:test';
import {bindLetterBundle} from '../local/letter-bundle.mjs';
import {pqKey} from '../site/pqc.mjs';
import {letterBundle} from './letter-bundle-fixture.mjs';

const path='KAGIROI_DAWN_PQC_WASM', pin='KAGIROI_DAWN_PQC_SHA256';
const fixture=await letterBundle();
const {build,displaySHA256}=fixture;
function clear(t) {
  for (const key of [path,pin]) {
    const saved=process.env[key];
    delete process.env[key];
    t.after(()=>{
      if (saved===undefined) delete process.env[key];
      else process.env[key]=saved;
    });
  }
}

test('generation, assets, module and the original verifier must agree',async t=>{
  const {folder,home}=await fixture.write(t);
  assert.equal((await bindLetterBundle(build,folder)).displaySHA256,displaySHA256);
  await assert.rejects(bindLetterBundle('f'.repeat(64),folder),/配布世代/);
  for (const change of [
    display=>display.size++,
    display=>display.integrity='sha256-'+Buffer.alloc(32).toString('base64'),
    (_,files)=>files['display.wasm']='0'.repeat(64),
    (_,files)=>delete files['display.wasm']
  ]) {
    const other=await letterBundle({},change);
    const alternate=await other.write(t);
    await assert.rejects(bindLetterBundle(other.build,alternate.folder),/display.wasm/);
  }
  await writeFile(join(folder,'assets.json'),'{}');
  await assert.rejects(bindLetterBundle(build,folder),/ハッシュ/);
  const fresh=await fixture.write(t);
  const image=join(fresh.folder,'display.wasm'), linked=join(home,'other.wasm');
  await rename(image,linked);
  await symlink(linked,image);
  await assert.rejects(bindLetterBundle(build,fresh.folder),{code:'ELOOP'});
});

test('a compiled module cannot outlive a changed Node pin or path',async t=>{
  const {folder,home}=await fixture.write(t);
  clear(t);
  process.env[path]=join(folder,'display.wasm');
  const key=()=>pqKey(new Uint8Array(32));
  assert.equal((await key()).length,2592);
  process.env[pin]='0'.repeat(64);
  await assert.rejects(key(),/ハッシュ/);
  await assert.rejects(bindLetterBundle(build,folder),/ハッシュ/);
  process.env[pin]=displaySHA256;
  assert.equal((await key()).length,2592);
  const wrong=join(home,'wrong.wasm');
  await writeFile(wrong,'different bytes');
  process.env[path]=wrong;
  await assert.rejects(key(),/ハッシュ/);
  await assert.rejects(bindLetterBundle(build,folder),/配布原本/);
  delete process.env[path];
  await assert.rejects(key(),/KAGIROI_DAWN_PQC_WASM/);
  await bindLetterBundle(build,folder);
  assert.equal((await key()).length,2592);
});

test('validate the bytes read at compilation even after successful bundle discovery',async t=>{
  const {folder}=await fixture.write(t);
  clear(t);
  process.env[path]=join(folder,'display.wasm');
  assert.equal((await bindLetterBundle(build)).displaySHA256,displaySHA256);
  assert.equal(process.env[pin],displaySHA256);
  await writeFile(process.env[path],'changed after inventory');
  await assert.rejects(pqKey(new Uint8Array(32)),/ハッシュ/);
  await assert.rejects(bindLetterBundle(build),/ハッシュ/);
});
