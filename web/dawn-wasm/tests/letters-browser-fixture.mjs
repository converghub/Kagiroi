// Serve an isolated, content-addressed test package. The page, its real
// DisplayOS verifier, and module Workers all use the same loopback origin.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { lstat, mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, firefox, webkit } from 'playwright';

const digest=(data,format='hex')=>createHash('sha256').update(data).digest(format);
const security="default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; "+
  "connect-src 'self'; style-src 'self'; img-src 'self' data: blob:";

export async function serveLetters({page,script,extra=[]}={}) {
  const wasm=process.env.KAGIROI_DAWN_PQC_WASM;
  assert(wasm,'KAGIROI_DAWN_PQC_WASM must point to a built display.wasm');
  const stat=await lstat(wasm);
  assert(stat.isFile() && stat.size>0 && stat.size<=16*1024*1024);
  const display=await readFile(wasm);
  assert.equal(display.length,stat.size);
  const sha256=digest(display);
  if (process.env.KAGIROI_DAWN_PQC_SHA256!==undefined)
    assert.equal(sha256,process.env.KAGIROI_DAWN_PQC_SHA256);
  const modules={display:{size:display.length,integrity:'sha256-'+digest(display,'base64')}};
  const files=new Map([['display.wasm',display],['modules.json',Buffer.from(JSON.stringify(modules))]]);
  const common=['adoption','craft-program','letters-wire','letters','timing','update-links',
    'updater','updater-pool','updater-transfer'].map(name=>'city/'+name+'.mjs');
  for (const name of ['assets.mjs','pqc.mjs',...common,...extra]) {
    assert.match(name,/^(?:city\/)?[a-z0-9-]+\.(?:mjs|css)$/);
    files.set(name,await readFile(new URL('../site/'+name,import.meta.url)));
  }
  if (script) files.set('fixture.mjs',Buffer.from(script));
  const inventory=Buffer.from(JSON.stringify(Object.fromEntries(
    [...files].map(([name,body])=>[name,digest(body)]))));
  const build=digest(inventory);
  files.set('assets.json',inventory);
  files.set('',Buffer.from(page? page(build) :
    '<!doctype html><meta charset=utf-8><link rel=icon href=data:,><title>City</title>'));
  const prefix='/'+build+'/', seen=new Set(), outside=[];
  let endpoint;
  const server=createServer((req,res)=>{
    const name=req.url.slice(prefix.length);
    if (req.method!=='GET' || req.headers.host!==endpoint.host ||
        !req.url.startsWith(prefix) || !files.has(name)) {
      outside.push(req.url);
      return res.writeHead(404).end();
    }
    const mime=!name?'text/html':name.endsWith('.mjs')?'text/javascript':
      name.endsWith('.css')?'text/css':name.endsWith('.json')?'application/json':'application/wasm';
    seen.add(name);
    res.writeHead(200,{'Content-Type':mime,'Cache-Control':'no-store','Content-Security-Policy':security});
    res.end(files.get(name));
  });
  await new Promise((ok,fail)=>server.once('error',fail).listen(0,'127.0.0.1',ok));
  endpoint=new URL('http://127.0.0.1:'+server.address().port+prefix);
  return {server,entry:endpoint.href,build,sha256,check(){
    assert.deepEqual(outside,[]);
    for (const name of ['pqc.mjs','assets.json','modules.json','display.wasm'])
      assert(seen.has(name),'missing verified fixture request: '+name);
  }};
}

// Reuse the same isolated home across process restarts in one test only.
export async function launchLetters(name,timeout) {
  assert(['chromium','firefox','webkit'].includes(name));
  const engine=({chromium,firefox,webkit})[name], options={timeout};
  if (name==='chromium') options.channel='chromium';
  let home,browser;
  async function close() {
    try { await browser?.close(); }
    finally { if (home) await rm(home,{recursive:true,force:true}); }
  }
  try {
    if (name==='firefox' && process.platform==='darwin') {
      home=await mkdtemp(join(tmpdir(),'letters-fx-'));
      for (const dir of ['Desktop','Downloads','Documents','Library','Library/Application Support',
        'Library/Caches','Pictures','Music','Movies','Public']) await mkdir(join(home,dir),{mode:0o700});
      options.env={HOME:home,CFFIXED_USER_HOME:home,TMPDIR:home+'/'};
      for (const key of ['PATH','USER','LOGNAME','LANG','LC_ALL','TZ'])
        if (process.env[key]) options.env[key]=process.env[key];
    }
    browser=await engine.launch(options);
    return {browser,close,persistent:path=>engine.launchPersistentContext(path,{...options,serviceWorkers:'block'})};
  } catch (error) { await close(); throw error; }
}
