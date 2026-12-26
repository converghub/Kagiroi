import assert from 'node:assert/strict';
import test from 'node:test';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {mkdir,mkdtemp,readFile,realpath,rm,symlink,writeFile} from 'node:fs/promises';
import {archive,experimentPack} from '../local/explore.mjs';
import {edition,experimentPlan,receipt,replay,runHeader,sha256} from '../local/exploration.mjs';
import {nearby,verified} from '../local/frontier.mjs';

const build='1'.repeat(64),root='2'.repeat(64),head='3'.repeat(64),middle='4'.repeat(64);
const pack={build,root};
const current=runHeader(pack,'local',1,1);
const old={...current,schema:'kagiroi.dawn.experiment.v1'};
delete old.card_format;
const event={base:{id:root},winner:null};
function record(header,card=null,fields={}) {
  const report={...header,events:[event],head:root,card:card===null?null:sha256(card),...fields};
  const text=JSON.stringify(report);
  return {report,text,id:sha256(text),card};
}
async function scratch(t) {
  // macOS normally spells the temporary root via the /var alias.
  // Canonicalize only that root and keep the real archive checks intact.
  const home=await mkdtemp(join(await realpath(tmpdir()),'archive-test-'));
  t.after(()=>rm(home,{recursive:true,force:true}));
  const store=archive(home);
  async function fixture({id,text,card},legacy=true) {
    const dir=store.directory(id,build,legacy);
    await mkdir(dir,{recursive:true,mode:0o700});
    if (card!==null) await writeFile(join(dir,'plan.kagiroi'),card,{flag:'wx'});
    if (text!==undefined) await writeFile(join(dir,'report.json'),text,{flag:'wx'});
    return dir;
  }
  return {home,...store,fixture};
}

test('current writes are exclusive and reopening never modifies a legacy receipt',async t=>{
  const {home,read,inventory,publish,directory,fixture}=await scratch(t);
  const original=record(old), next=record(current);
  const dir=await fixture(original);
  const before=await readFile(join(dir,'report.json'));
  assert.equal(edition,'ml-dsa-87.v2');
  assert.equal(current.schema,'kagiroi.dawn.experiment.v2');
  assert.equal(current.card_format,edition);
  assert.equal(await publish(pack,next),next.id);
  assert.equal(directory(next.id,build),join(home,edition,build,next.id));
  assert.equal(directory(original.id,build,true),join(home,build,original.id));
  assert.deepEqual(await inventory(),[{build,id:original.id},{build,id:next.id}]);
  for (const [sample,legacy] of [[original,true],[next,false]]) {
    const stored=await read(sample.id,build);
    assert.deepEqual(stored,{text:sample.text,card:null,legacy});
    assert.equal(receipt(sample.id,build,stored).legacy,legacy);
    assert.throws(()=>receipt(sample.id,build,{...stored,legacy:!legacy}));
  }
  await assert.rejects(publish(pack,next));
  await assert.rejects(publish(pack,original));
  assert.deepEqual(await readFile(join(dir,'report.json')),before);
  assert.throws(()=>directory(next.id,'../'+build));
  assert.throws(()=>directory([next.id],build));
});

test('a current folder and its legacy namesake conflict even on interrupted publication',async t=>{
  for (const text of [undefined,'{}',record(old).text]) {
    const {read,inventory,fixture}=await scratch(t),sample=record(old);
    await fixture(sample);
    await fixture({...sample,text},false);
    await assert.rejects(inventory(),/duplicate archive namespaces/);
    await assert.rejects(read(sample.id,build),/duplicate archive namespaces/);
  }
});

test('incomplete current records, conflicting cards and undecodable bytes cannot become history',async t=>{
  for (const [sample,reason] of [
    [{...record(current),text:undefined},{code:'ENOENT'}],
    [{...record(current),card:'unexpected card'},/archive card mismatch/],
    [{...record(current,'missing card'),card:null},/archive card mismatch/],
    [{...record(current),text:Buffer.from([0xff])},{code:'ERR_ENCODING_INVALID_ENCODED_DATA'}]
  ]) {
    const {read,fixture}=await scratch(t);
    await fixture(sample,false);
    await assert.rejects(read(sample.id,build),reason);
  }
});

test('normalizing the temporary parent never permits an archive alias',async t=>{
  const {home}=await scratch(t);
  await mkdir(join(home,'real'));
  await symlink('real',join(home,'alias'),'dir');
  await assert.rejects(archive(join(home,'alias')).inventory(),/invalid archive folder/);
});

test('the desk chooses the package independently of the experiment',async t=>{
  const {home}=await scratch(t);
  await assert.rejects(experimentPack(build,join(home,middle,'display.wasm')),/different experiment generation/);
  await assert.rejects(experimentPack(build,join(home,build,'other.wasm')),/expected display.wasm/);
  await assert.rejects(experimentPack([build]),{code:'ERR_ASSERTION'});
});

test('the desk must read every ancestor before a plan can leave the local archive',async t=>{
  const {fixture,read}=await scratch(t);
  const parent=record({...old,base:middle});
  const child=record({...current,base:parent.id});
  await fixture(parent);
  await fixture(child,false);
  const reads=[];
  await assert.rejects(experimentPlan(pack,child.id,async (id,build)=>{
    reads.push(id);
    return read(id,build);
  }),/missing archive record/);
  assert.deepEqual(reads,[child.id,parent.id,middle]);
});

test('a correctly addressed parent with a different founder must stop the transfer',async t=>{
  const {fixture,read}=await scratch(t);
  const parent=record({...old,root:middle},null,{head:middle,events:[{base:{id:middle},winner:null}]});
  const child=record({...current,base:parent.id});
  await fixture(parent);
  await fixture(child,false);
  await assert.rejects(experimentPlan(pack,child.id,read),/archive founder mismatch/);
});

// Obsolete signatures are never checked or reissued. Dummy signature bytes
// deliberately demonstrate why these rows cannot select or reject a trial.
const point=Buffer.alloc(65,4).toString('base64url');
const signature=Buffer.alloc(64).toString('base64url');
const encode=step=>Buffer.from(JSON.stringify(step)).toString('base64url')+'.'+signature;
function past(edit=()=>{}) {
  const a=['kagiroi.city.compiler-step.v1',build,point,[1,2,head,null],
    [root,middle,[[0,0,1,3,1,2]]],[130,70,80,120,65,80]];
  const b=['kagiroi.city.compiler-step.v2',build,point,[2,2,head,sha256(JSON.stringify(a))],
    [middle,head,[[1,1,3,7,10,2]]],[120,65,80,110,65,74]];
  edit(a,b);
  return JSON.stringify(['kagiroi.city.compiler-route.v1',encode(a),encode(b)]);
}
test('retired selectors remain named unverified records only',async t=>{
  const {read,inventory,fixture}=await scratch(t);
  const sample=record(old,past(),{head,events:[{...event,winner:head}]});
  await fixture(sample);
  const ids=await inventory();
  const {stats}=await verified(pack,ids,read);
  assert.deepEqual(stats.unverified,[{build,id:sample.id,reason:'retired_signature'}]);
  assert.equal(stats.reports,0);
  assert.equal(stats.proposals,0);
  assert.equal(stats.generations,0);
  assert.deepEqual(stats.sources,[]);
  await assert.rejects(replay(pack,sample.id,read),/historical route/);
  const child=record({...current,base:sample.id});
  await fixture(child,false);
  await assert.rejects(replay(pack,child.id,read),/historical route/);
  await assert.rejects(experimentPlan(pack,child.id,read),/historical route/);
  await assert.rejects(verified(pack,await inventory(),read),/retired portfolio ancestor/);
});

test('header, bytes, generation and format still matter when cataloguing retired data',()=>{
  const validate=(card,header=old,fields={})=>{
    const sample=record(header,card,{head,...fields});
    return receipt(sample.id,build,{...sample,legacy:header===old});
  };
  assert(validate(past()).retired);
  for (const card of [past()+' ',past().replace('route.v1','route.v3'),past().replace('route.v1','unknown'),
    past((a,b)=>b[1]=head),past((a,b)=>b[3][3]=middle),past((a,b)=>b[4][1]=middle),
    past((a,b)=>b[4][2][0][2]=4),past((a,b)=>b[0]='kagiroi.city.compiler-step.v4'),
    past((a,b)=>b[5][0]=115),past((a,b)=>b.push('unexpected'))]) assert.throws(()=>validate(card));
  assert.throws(()=>validate(past(),current));
  assert.throws(()=>validate(past(),old,{card:head}));
  assert.throws(()=>validate(past(),old,{head:root}));
  assert.throws(()=>validate(null,current,{events:[{...event,winner:head}]}));
  for (const header of [{...current,card_format:'v1'},{...current,root:[root]},
    {...current,direct_merge:true},{...current,build:middle}]) assert.throws(()=>validate(null,header));
});

test('a sibling never suppresses a race when its ancestry is missing',async()=>{
  const base={id:root,bytes:1024,totals:{kernel:4,orchestrator:4},
    typing:{totals:{kernel:1,orchestrator:1},baseline:{kernel:2,orchestrator:2}}};
  const trial={base,traffic:{width:1,requests:1024},candidates:[{...base,id:head,patch:[],reasons:[]}],
    winner:null};
  const {text,id}=record({...current,base:middle},null,{events:[trial]});
  const read=()=>({text,card:null});
  const screen=ids=>nearby(pack,{head:root},ids,read,trial,trial.candidates);
  await assert.rejects(screen([{build,id}]),/missing or retired portfolio ancestor/);
  await assert.rejects(screen([{build,id},{build,id}]),/duplicate archive namespaces/);
  await assert.rejects(screen(Array(257).fill({build,id})));
  const pastRun=record(old,past(),{events:[trial],head});
  const ignored=await nearby(pack,{head:root},[{build,id:pastRun.id}],
    ()=>({...pastRun,legacy:true}),trial,trial.candidates);
  assert.equal(ignored.reason,null);
  assert.deepEqual(ignored.previous,[]);
});
