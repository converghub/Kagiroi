// Offline browser check. Fulfil only the exact, pre-verified local package files.
// The two harness modules are test fixtures and are never shipped with Dawn.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {lstat,readFile,mkdtemp,mkdir,rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {basename,join,resolve} from 'node:path';
import {createServer} from 'node:http';
import {chromium,firefox,webkit} from 'playwright';

const [dir,image,engine='chromium']=process.argv.slice(2);
if (!dir || !image || !['chromium','firefox','webkit'].includes(engine))
  throw Error('usage: node pqc-browser.mjs GENERATION_DIR SMALL_DEV_KEX [chromium|firefox|webkit]');
const directory=resolve(dir), generation=basename(directory);
const hex=data=>createHash('sha256').update(data).digest('hex');
const inventory=await readFile(join(directory,'assets.json'));
assert.equal(hex(inventory),generation);
const assets=JSON.parse(inventory);
const files=new Map([['assets.json',inventory]]);
for (const path of ['modules.json','assets.mjs','pqc.mjs','city/updater-transfer.mjs',
  'cpp/sdk.mjs','foreign/format.mjs','foreign/kex.mjs','display.wasm','display.wasm.pack']) {
  if (path.endsWith('.pack') && !Object.hasOwn(assets,path)) continue;
  const data=await readFile(join(directory,path));
  assert.equal(hex(data),assets[path],path);
  files.set(path,data);
}
const info=await lstat(image);
assert.ok(info.isFile() && info.size>104 && info.size<=1024*1024,'use a small development KEX such as hello_world.kex');
const capsule=await readFile(image);

// Run the very same calls in a page and its module Worker. No owner vault,
// page globals or service-worker cache participates in these test operations.
async function exercise(base64) {
  const {pqKey,pqSign,pqVerify}=await import('./pqc.mjs');
  const {inspectKex}=await import('./foreign/kex.mjs');
  const text=new TextEncoder().encode('Dawn 便り 204');
  const seed=new Uint8Array(await crypto.subtle.digest('SHA-256',
    new TextEncoder().encode('Kagiroi distribution approval test only')));
  const key=await pqKey(seed);
  const signature=await pqSign(seed,text);
  seed.fill(0);
  const valid=await pqVerify(key,text,signature);
  text[0]^=1;
  const tampered=await pqVerify(key,text,signature);
  const bytes=Uint8Array.from(atob(base64),c=>c.charCodeAt(0));
  const result=await inspectKex(bytes);
  bytes[bytes.length-1]^=1;
  const rejected=await inspectKex(bytes).then(()=>false,e=>e.message.includes('照合'));
  return {valid,tampered,rejected,key:key.length,signature:signature.length,
    file:result.file,executed:result.executed};
}

// Firefox fetches module Worker dependencies outside Playwright's page
// interception. Serve exactly the allowlisted bytes on a random loopback
// port instead, with the same restricted origin for page and worker.
files.set('test-page.mjs',Buffer.from('export '+exercise.toString()));
files.set('test-worker.mjs',Buffer.from("import {exercise} from './test-page.mjs'; self.onmessage=async e=>{try{postMessage(await exercise(e.data))}catch(err){postMessage({error:err.message})}};"));
files.set('',Buffer.from('<!doctype html><link rel=icon href=data:,>'));
const options={timeout:30000};
if(engine==='chromium') options.channel='chromium';
const outside=[];
const prefix='/'+generation+'/';
let testing,endpoint;
const server=createServer((req,res)=>{
  const path=req.url.slice(prefix.length);
  if(!testing || req.method!=='GET' || req.headers.host!==endpoint.host || !req.url.startsWith(prefix) || !files.has(path)){
    outside.push(req.url);
    res.writeHead(404).end();
    return;
  }
  testing.seen.add(path);
  let body=files.get(path);
  // Extra JSON whitespace parses successfully. The inventory commitment
  // is the only way to detect such a change before compiling code.
  if(path===testing.corrupt || path===testing.corrupt+'.pack') body=Buffer.concat([body,Buffer.of(32)]);
  const type=!path?'text/html':path.endsWith('.mjs')?'text/javascript':path.endsWith('.json')?
    'application/json':path.endsWith('.wasm')?'application/wasm':'application/octet-stream';
  res.writeHead(200,{'Content-Type':type,'Cache-Control':'no-store','Content-Security-Policy':
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src 'self'; img-src data:"});
  res.end(body);
});
await new Promise((resolve,reject)=>server.once('error',reject).listen(0,'127.0.0.1',resolve));
endpoint=new URL('http://127.0.0.1:'+server.address().port+prefix);
const base=endpoint.href;
let temp, browser;
try {
  if(engine==='firefox' && process.platform==='darwin') {
    temp=await mkdtemp(join(tmpdir(),'dawn-fx-'));
    // macOS would create these private test directories with its home
    // folder protection, preventing removal even after the browser exits.
    for(const name of ['Desktop','Downloads','Documents','Library','Library/Application Support','Library/Caches','Pictures','Music','Movies','Public']) await mkdir(join(temp,name),{mode:0o700});
    options.env={HOME:temp,CFFIXED_USER_HOME:temp,TMPDIR:temp+'/'};
    for (const name of ['PATH','USER','LOGNAME','LANG','LC_ALL','TZ']) {
      if (process.env[name]) options.env[name]=process.env[name];
    }
  }
  browser=await ({chromium,firefox,webkit})[engine].launch(options);
  for (const corrupt of [null,'assets.json','modules.json','display.wasm']) {
    const context=await browser.newContext({serviceWorkers:'block'});
    try {
      const seen=new Set();
      testing={seen,corrupt};
      await context.route('**/*',route=>{
        const url=route.request().url();
        if(url.startsWith(base)) return route.continue();
        outside.push(url);
        return route.abort();
      });
      const page=await context.newPage();
      await page.goto(base);
      const results=await page.evaluate(async base64=>{
        const {exercise}=await import('./test-page.mjs');
        const worker=new Worker('./test-worker.mjs',{type:'module'});
        try {
          const other=new Promise((resolve,reject)=>{
            const timer=setTimeout(()=>reject(Error('worker timeout')),30000);
            worker.onmessage=e=>{clearTimeout(timer);resolve(e.data);};
            worker.onerror=e=>{clearTimeout(timer);reject(Error(e.message));};
            worker.postMessage(base64);
          });
          return await Promise.all([exercise(base64).catch(error=>({error:error.message})),other]);
        } finally { worker.terminate(); }
      },capsule.toString('base64'));
      assert.deepEqual(outside,[]);
      assert.ok(seen.has('assets.json'));
      if (corrupt!=='assets.json') assert.ok(seen.has('modules.json'));
      const fetched=seen.has('display.wasm')||seen.has('display.wasm.pack');
      assert.equal(fetched,corrupt===null || corrupt==='display.wasm');
      for (const result of results) {
        if (corrupt) assert.ok(result.error,'modified '+corrupt+' was accepted');
        else assert.deepEqual(result,{valid:true,tampered:false,rejected:true,key:2592,signature:4627,
          file:hex(capsule),executed:false});
      }
    } finally { await context.close(); }
  }
  assert.deepEqual(outside,[]);
  console.log(JSON.stringify({schema:'kagiroi.dawn.pqc_browser.v1',engine,generation,outside:outside.length,
    scopes:['page','worker'],rejected_per_scope:3,role:'diagnostic_fallback',
    acceptance_eligible:false,release_proof:false}));
} finally {
  await browser?.close();
  server.close();
  if(temp) await rm(temp,{recursive:true,force:true});
}
