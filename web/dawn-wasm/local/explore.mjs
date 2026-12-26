#!/usr/bin/env node
// Local front door for an owner or a connected assistant. No network
// listener, daemon, Git mutation, user profile, arbitrary script or URL.
import assert from 'node:assert/strict';
import {parseArgs} from 'node:util';
import {createHash} from 'node:crypto';
import {constants as fs} from 'node:fs';
import {lstat,mkdir,open,readdir,realpath,writeFile} from 'node:fs/promises';
import {basename,dirname,join,relative,resolve,sep} from 'node:path';
import {fileURLToPath} from 'node:url';
import {pathLimit} from '../site/compiler/cards.mjs';
import {identity} from '../site/compiler/race.mjs';
import {auditMix,exhausted,nearby,verified} from './frontier.mjs';
import {edition,flags,hex,observe,receipt,replay,run,runHeader,sha256,summarize} from './exploration.mjs';

const here=fileURLToPath(new URL('.',import.meta.url));
const site=resolve(here,'../site');
const root=resolve(here,'../../..');
const out=join(root,'out');
const library=join(out,'dawn-explore');
const usage=[
  'node web/dawn-wasm/local/explore.mjs <action> --bundle <out/.../sha256>',
  '  observe [--width 1..8]',
  '  run [--plan local|input-3|space-5|balance-7|mlx|omlx|strata|dflash2|weave|expanded|genetic-local|genetic] [--rounds 1..16] [--width 1..8]',
  '  continue --id <sha256> [--rounds 1..16] [--plan ...]',
  '  fork --from <previous build sha256> --id <sha256> [--rounds 1..16] [--plan ...]',
  '  review --id <sha256>',
  '  frontier',
  '  advance --id <sha256> [--from <build sha256>] [--plan genetic|...]',
  'A participant may combine input, space, balance with 3, 5, 7. No account identity is asserted.',
  'The default plan runs only three local strategies. --width replays synthetic input, never actual edits.'
].join('\n');
function argumentsFor(args) {
  if (args.length===1 && args[0]==='--help') return null;
  const [action,...rest]=args;
  const fields={observe:['width'],run:['width','rounds','plan'],continue:['id','rounds','plan'],
    fork:['id','from','rounds','plan'],review:['id'],frontier:[],advance:['id','from','plan']};
  assert(Object.hasOwn(fields,action),'choose observe, run, continue, fork, review, frontier or advance');
  const options=Object.fromEntries(['bundle',...fields[action]].map(name=>[name,{type:'string'}]));
  const {values,tokens}=parseArgs({args:rest,options,strict:true,tokens:true});
  assert(tokens.length===Object.keys(values).length && values.bundle,'pass each flag once');
  if (fields[action].includes('id')) assert(hex.test(values.id),'expected the previous run ID');
  if (action==='fork' || values.from!==undefined) assert(hex.test(values.from),'expected the previous build ID');
  for (const k of ['width','rounds']) if (k in values) {
    assert(/^(?:[1-9]|1[0-6])$/.test(values[k]) && (k!=='width' || Number(values[k])<=8),'invalid '+k);
  }
  return {...values,action};
}
async function file(path,limit=1<<20) {
  assert.equal(await realpath(path),path);
  const h=await open(path,fs.O_RDONLY|fs.O_NOFOLLOW|fs.O_NONBLOCK);
  try {
    const info=await h.stat();
    assert(info.isFile() && info.size>0 && info.size<=limit,'invalid local artifact');
    const bytes=Buffer.alloc(info.size+1);
    let offset=0;
    while (offset<bytes.length) {
      const {bytesRead}=await h.read(bytes,offset,bytes.length-offset,null);
      if (!bytesRead) break;
      offset+=bytesRead;
    }
    assert.equal(offset,info.size);
    return bytes.subarray(0,offset);
  } finally {
    await h.close();
  }
}
async function packAt(bundle,expectedDisplay) {
  const path=resolve(bundle), build=basename(path);
  assert(hex.test(build) && path.startsWith(out+sep) && await realpath(path)===path,'expected a local bundle under out/');
  const index=await file(join(path,'assets.json'));
  assert.equal(sha256(index),build);
  const assets=JSON.parse(index);
  const bytes=async key=>{
    const raw=await file(join(path,key),key==='display.wasm'?16<<20:1<<20);
    assert.equal(sha256(raw),assets[key]);
    return raw;
  };
  // Import from this checkout only. Reject a package from an older optimizer
  // rather than running JS found in that bundle.
  const required=['pqc.mjs','assets.mjs','city/updater-transfer.mjs','runtime-variant.mjs','city/letters-wire.mjs','city/craft-program.mjs','city/timing.mjs',
    ...['race','cards','code','discover','evidence','exercise','genetics','journal','partner','pressure','profile','proof','review']
      .map(k=>'compiler/'+k+'.mjs')];
  for (const key of required) assert.equal(sha256(await file(join(site,key))),assets[key],'different compiler: '+key);
  const manifest=JSON.parse(await bytes('modules.json'));
  assert(manifest.linux_userland===false && manifest.local_handoff?.schema==='kagiroi.web.local_handoff.v1',
    'use the private local-handoff bundle');
  const module=async name=>{
    const data=await bytes(name==='topology'?'orch_topology.toml':name+'.wasm');
    assert.equal(manifest[name].size,data.length);
    assert.equal(manifest[name].integrity,'sha256-'+createHash('sha256').update(data).digest('base64'));
    return new Uint8Array(data);
  };
  // Pin the same immutable verifier as Dawn. The Node loader checks the
  // digest again on the exact bytes supplied to the Wasm compiler.
  const digest=sha256(await module('display'));
  if (expectedDisplay!==undefined) assert.equal(digest,expectedDisplay,'different DisplayOS verifier');
  const founder={kernel:await module('kernel'),orchestrator:await module('orchestrator')};
  const topology=await module('topology'), root=await identity(founder);
  process.env.KAGIROI_DAWN_PQC_WASM=join(path,'display.wasm');
  process.env.KAGIROI_DAWN_PQC_SHA256=digest;
  return {build,founder,topology,root};
}

// Use the same generation as the receiving desk. A report never chooses
// the package, the founder, the verifier, or a replacement compiler.
export async function experimentPack(build,display=process.env.KAGIROI_DAWN_PQC_WASM) {
  assert(typeof build==='string' && hex.test(build));
  const folder=display===undefined?join(out,'wasm','dawn',build):dirname(resolve(display));
  assert.equal(basename(folder),build,'different experiment generation');
  if (display!==undefined) assert.equal(resolve(display),join(folder,'display.wasm'),'expected display.wasm');
  return packAt(folder,process.env.KAGIROI_DAWN_PQC_SHA256);
}

async function folder(path) {
  try { await mkdir(path,{mode:0o700}); } catch(error) { if (error.code!=='EEXIST') throw error; }
  const info=await lstat(path);
  assert(info.isDirectory() && (info.mode&0o077)===0 && info.uid===process.getuid() &&
    await realpath(path)===path,'expected a private local result directory');
}
async function exists(path) {
  try { await lstat(path); return true; }
  catch(error) { if (error.code!=='ENOENT') throw error; return false; }
}
async function isFolder(path) {
  if (!await exists(path)) return false;
  assert((await lstat(path)).isDirectory() && await realpath(path)===path,'invalid archive folder');
  return true;
}

// The CLI always uses its private out/dawn-explore. An earlier directory
// without an edition is read-only. Never select a namespace by opening a
// file and retrying it in the other namespace on an error.
export function archive(home=library) {
  const current=join(home,edition);
  function directory(id,build,legacy=false) {
    assert(typeof id==='string' && hex.test(id) && typeof build==='string' && hex.test(build));
    return join(legacy?home:current,build,id);
  }
  async function locate(id,build) {
    const path=directory(id,build);
    if (!await isFolder(home)) return null;
    const present=await isFolder(current) && await isFolder(join(current,build)) && await isFolder(path);
    const old=await isFolder(join(home,build)) && await isFolder(directory(id,build,true));
    assert(!(present && old),'duplicate archive namespaces');
    return present?{path,legacy:false}:old?{path:directory(id,build,true),legacy:true}:null;
  }
  async function read(id,build) {
    const entry=await locate(id,build);
    assert(entry,'missing archive record');
    const {path,legacy}=entry;
    const decode=bytes=>new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(bytes);
    const text=decode(await file(join(path,'report.json'),2<<20));
    const signed=JSON.parse(text).card!==null;
    const recipe=join(path,'plan.kagiroi');
    assert.equal(await exists(recipe),signed,'archive card mismatch');
    const card=signed?decode(await file(recipe,pathLimit)):null;
    return {text,card,legacy};
  }
  async function publish(pack,{report,card}) {
    const text=JSON.stringify(report);
    assert(Buffer.byteLength(text)<=(2<<20));
    const id=sha256(text), path=directory(id,pack.build);
    assert.equal(receipt(id,pack.build,{text,card}).header.root,pack.root);
    assert(!await locate(id,pack.build),'archive record already exists');
    await folder(home);
    await folder(current);
    await folder(join(current,pack.build));
    // An incomplete run never has report.json and cannot be resumed.
    await mkdir(path,{mode:0o700});
    const options={mode:0o600,flag:'wx',flush:true};
    if (card!==null) await writeFile(join(path,'plan.kagiroi'),card,options);
    await writeFile(join(path,'report.json'),text,options);
    assert.deepEqual(await read(id,pack.build),{text,card,legacy:false});
    return id;
  }
  async function inventory() {
    const ids=[],seen=new Set();
    async function names(path) {
      const rows=await readdir(path,{withFileTypes:true});
      const selected=rows.filter(e=>hex.test(e.name));
      assert(selected.length<=256 && selected.every(e=>e.isDirectory()));
      return selected.map(e=>e.name).sort();
    }
    for (const base of [home,current]) {
      if (!await isFolder(base)) continue;
      for (const build of await names(base)) {
        const parent=join(base,build);
        assert(await isFolder(parent));
        for (const id of await names(parent)) {
          const path=join(parent,id);
          assert(await isFolder(path));
          // A partial current write cannot hide behind a complete old run.
          const key=build+'/'+id;
          assert(!seen.has(key),'duplicate archive namespaces');
          seen.add(key);
          if (await exists(join(path,'report.json'))) ids.push({build,id});
          assert(ids.length<=256);
        }
      }
    }
    return ids;
  }
  return {directory,read,publish,inventory};
}

async function main() {
  process.umask(0o077);
  const args=argumentsFor(process.argv.slice(2));
  if (!args) return console.log(usage);
  const pack=await packAt(args.bundle);
  const info={...flags,action:args.action,build:pack.build,root:pack.root,
    external_account_verified:false,installed:false,independent_timing:false};
  if (args.action==='observe') {
    const width=Number(args.width??1);
    return console.log(JSON.stringify({...info,width,...await observe(pack,width)}));
  }
  assert(args.from!==pack.build,'fork needs a different build');
  // Read only the old receipts and signed selectors. Run the current
  // compiler against the current founder and recount every source edit.
  const {read:load,directory,publish,inventory}=archive();
  if (args.action==='review') {
    const row=receipt(args.id,pack.build,await load(args.id,pack.build));
    assert.equal(row.header.root,pack.root);
    if (row.retired) {
      const evidence_root=relative(root,directory(args.id,pack.build,true));
      return console.log(JSON.stringify({...info,id:args.id,evidence_root,
        report:join(evidence_root,'report.json'),card:null,can_continue:false,
        unverified:true,reason:'retired_signature'}));
    }
  }
  if (args.action==='frontier') {
    const {stats}=await verified(pack,await inventory(),load);
    return console.log(JSON.stringify({...info,archive:stats}));
  }
  const prior=args.id?await replay({...pack,build:args.from??pack.build},args.id,load):null;
  let admit;
  if (args.action==='advance') {
    args.plan??='genetic';
    admit=async(event,versions)=>{
      const candidates=event.stop?[]:versions.slice(1).map(v=>v.record);
      info.screen=await nearby(pack,prior,await inventory(),load,event,candidates);
      if (info.screen.reason) return false;
      info.audit=auditMix(pack.topology,versions,event.traffic.width);
      if (!info.audit.ok) info.screen.reason='unseen_workload_regressed';
      return info.audit.ok;
    };
  }
  let result=prior;
  if (args.action!=='review') {
    const width=prior?.history.at(-1).traffic.width??Number(args.width??1);
    const header=runHeader(pack,args.plan??'local',width,Number(args.rounds??1),args.id??null,args.from??null);
    const reason=admit && exhausted(prior.history,Boolean(header.from));
    if (reason) info.screen={reason,proposed:0};
    const execution=reason?null:await run(pack,prior,header,admit);
    if (!execution) {
      assert(info.screen?.reason);
      return console.log(JSON.stringify({...info,plan:header.plan,prior:prior.id,head:prior.head,
        measured:0,selected:0,continuation:false,diverted:true}));
    }
    const id=await publish(pack,execution);
    result={head:execution.report.head,id,history:[...(prior?.history??[]),...execution.report.events]};
  }
  const {id,head,history}=result;
  const evidence_root=relative(root,directory(id,pack.build,result.legacy));
  const selected=history.filter(e=>e.winner).length;
  const tested=history.reduce((s,e)=>s+e.candidates.length,0);
  const output={...info,id,head,evidence_root,report:join(evidence_root,'report.json'),
    card:selected?join(evidence_root,'plan.kagiroi'):null,
    selected,tested,passed_over:tested-selected,can_continue:Boolean(history.at(-1).winner)&&history.length<16,
    generations:summarize(history)};
  console.log(JSON.stringify(output));
}
if (import.meta.main ?? (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url))) {
  main().catch(error=>{
    const detail=error.code==='ERR_ASSERTION' && error.actual!==undefined?
      'record, package or model mismatch':error.message.slice(0,160);
    console.error('Exploration stopped: '+detail);
    process.exitCode=1;
  });
}
