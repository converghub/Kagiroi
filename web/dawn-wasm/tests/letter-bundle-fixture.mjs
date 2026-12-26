// Only packaging metadata is synthetic. Sign and verify with real DisplayOS.
import {createHash} from 'node:crypto';
import {mkdir,mkdtemp,readFile,rm,writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

const digest=bytes=>createHash('sha256').update(bytes).digest('hex');

export async function letterBundle(programs={},change=()=>{}) {
  const wasm=await readFile(process.env.KAGIROI_DAWN_PQC_WASM);
  const displaySHA256=digest(wasm);
  const display={size:wasm.length,integrity:'sha256-'+Buffer.from(displaySHA256,'hex').toString('base64')};
  const files={'display.wasm':displaySHA256};
  change(display,files);
  const inventory=JSON.stringify({display,programs});
  const assets=JSON.stringify({...files,'modules.json':digest(inventory)});
  const build=digest(assets);
  async function write(t) {
    const home=await mkdtemp(join(tmpdir(),'city-letters-'));
    t.after(()=>rm(home,{recursive:true,force:true}));
    const folder=join(home,build);
    await mkdir(folder);
    for (const [name,bytes] of [['assets.json',assets],['modules.json',inventory],['display.wasm',wasm]])
      await writeFile(join(folder,name),bytes,{flag:'wx',mode:0o600});
    return {home,folder};
  }
  return {build,displaySHA256,inventory,write};
}
