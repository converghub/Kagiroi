// A local experiment uses the same proposer, replay and transfer protocol as
// Dawn. Nothing in a receipt is executable, and no decision installs a module
// on a user's desktop. A participant is a role, never a verified account.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {newKey,localIdentity} from '../site/city/letters-wire.mjs';
import {costs,pathLimit,readPath,selector,signDecisions} from '../site/compiler/cards.mjs';
import {recheck} from '../site/compiler/evidence.mjs';
import {engines,focusFor,matchAdvice} from '../site/compiler/partner.mjs';
import {identity,proposals,race} from '../site/compiler/race.mjs';
import {genetic,inherited,searches} from '../site/compiler/genetics.mjs';
import {inspectPath} from '../site/compiler/review.mjs';

// A v1 report predates signature namespacing. It can be unsigned, carry a
// retired ECDSA route or carry a current ML-DSA route from the transition.
export const edition='ml-dsa-87.v2';
export const hex=/^[a-f0-9]{64}$/;
export const sha256=bytes=>createHash('sha256').update(bytes).digest('hex');
export const flags=Object.freeze({
  role:'diagnostic_fallback',effect_class:'local_runtime_diagnostic',
  authorization_mode:'explicit_local_invocation',scope:'disposable_web_assembly',
  rollback_posture:'original_unchanged',acceptance_eligible:false,release_proof:false,direct_merge:false
});

function selection(plan) {
  assert.equal(typeof plan,'string');
  if (plan==='local') return {};
  if (searches.includes(plan)) return {search:plan};
  const match=/^(input|space|balance)-([357])$/.exec(plan);
  if (match) return {priority:match[1],limit:Number(match[2])};
  assert(Object.hasOwn(engines,plan),'unknown plan');
  return {engine:plan};
}

export async function observe({founder,topology},width) {
  let observation;
  const {evidence}=await proposals(founder,topology,[],undefined,
    {width,observe:sample=>{ observation=sample; }});
  assert(observation);
  return {observation,focus:focusFor(observation),inventory:evidence.inventory};
}

function participant(observation,{limit,priority}) {
  return {actor:'participant',focus:focusFor(observation),observation,priority,limit};
}

function consult(engine,observation) {
  const script=fileURLToPath(new URL('ask_compiler.py',import.meta.url));
  const result=spawnSync('python3',['-I','-B','-S',script,engine],{
    input:JSON.stringify(observation),encoding:'utf8',maxBuffer:4096,
    timeout:48000,env:{PATH:process.env.PATH},shell:false
  });
  assert.equal(result.status,0,'Qwen4 could not be consulted. No other model was used.');
  const {idea,receipt}=JSON.parse(result.stdout);
  assert.equal(idea.engine,engine);
  assert.equal(receipt.engine,engine);
  // Never turn model output into a command, account assertion, clock or verdict.
  assert(!Object.hasOwn(idea,'actor'));
  return matchAdvice({actor:'qwen4',...idea},observation);
}

const headOf=events=>events.findLast(e=>e.winner)?.winner || events[0].base.id;
function checkPlan(plan,event,previous) {
  const spec=selection(plan), idea=event.advice;
  assert(!event.visiting && !event.faults && event.skipped.length===0);
  assert.equal(event.search?.method,spec.search);
  if (genetic(plan)) assert.deepEqual(event.search.prior,inherited(previous));
  if (spec.engine) {
    assert(idea?.actor==='qwen4' && idea.engine===spec.engine && idea.limit);
  } else if (spec.limit) {
    assert.deepEqual(idea,participant(idea.observation,spec));
  } else assert.equal(idea,undefined);
}

export function runHeader({build,root},plan,width,rounds,base=null,from=null) {
  assert(typeof build==='string' && hex.test(build) && typeof root==='string' && hex.test(root));
  selection(plan);
  assert(Number.isInteger(width) && width>=1 && width<=8);
  assert(Number.isInteger(rounds) && rounds>=1 && rounds<=16);
  assert(base===null || (typeof base==='string' && hex.test(base)));
  if (from!==null) assert(base && typeof from==='string' && hex.test(from) && from!==build);
  return {schema:'kagiroi.dawn.experiment.v2',card_format:edition,...flags,build,root,plan,width,rounds,base,
    ...(from?{from}:{})};
}

// A new compiler can revisit an exhausted search, but not extend a losing
// program. Keep the empty stop in the budget and the replay. In particular,
// no timing rejection or tested failure can become an ancestor.
function parentOf(history,from) {
  for (let i=history.length-1;i>=0;i--) {
    const event=history[i];
    if (event.winner) return event;
    assert(from && event.stop==='insufficient_choices' && event.candidates.length===0,
      'cannot continue an unsuccessful comparison');
  }
}

// A continuation includes every ancestor decision, not a mutable pointer
// to its most recent module. Replay rejects missing or spliced ancestry.
export async function run(pack,start,header,admit) {
  assert(!admit || header.rounds===1);
  const {founder,topology}=pack;
  const spec=selection(header.plan);
  const history=start?.history ?? [];
  assert.equal(start?.id ?? null,header.base);
  assert(!start || start.head===headOf(history) && start.build===(header.from??pack.build) &&
    history.at(-1).traffic.width===header.width);
  assert(history.length+header.rounds<=16,'at most sixteen generations');
  let current=start?.pair ?? founder;
  const events=[];
  const task={width:header.width,search:spec.search,admit};
  if (spec.engine || spec.limit) task.consult=sample=>
    spec.engine?consult(spec.engine,sample):participant(sample,spec);
  for (let n=0;n<header.rounds;n++) {
    const previous=events.at(-1) ?? parentOf(history,header.from);
    if (genetic(spec.search)) task.prior=inherited(previous);
    const {evidence:event,deferred}=await race(current,topology,[],undefined,task);
    if (deferred) return null;
    checkPlan(header.plan,event,previous);
    const next=await recheck(founder,current,topology,event,[]);
    events.push(event);
    if (!next) break;
    current=next;
  }
  const lineage=[...history,...events];
  const decisions=lineage.filter(e=>e.winner);
  const head=await identity(current);
  assert.equal(head,headOf(lineage));
  let card=null;
  if (decisions.length) {
    const keys=await newKey();
    const owner={...await localIdentity(keys),build:pack.build};
    card=await signDecisions(owner,keys.privateKey,decisions,new AbortController().signal);
    await checkCard(pack,card,decisions,head);
  }
  return {report:{...header,events,head,card:card===null?null:sha256(card)},card};
}

async function checkCard(pack,card,decisions,head) {
  const route=await readPath(card,pack.build);
  assert.equal(route.length,decisions.length);
  for (const [i,{winner,base,candidates}] of decisions.entries()) {
    const chosen=candidates.find(c=>c.id===winner);
    assert.deepEqual(route[i].source,[base.id,winner,chosen.patch.map(selector)]);
    assert.deepEqual(route[i].report,costs(base,chosen));
  }
  const {tip}=await inspectPath(pack.founder,pack.topology,card,pack.build);
  assert.equal(tip,head);
}

// Recognize the old envelope for the historical inventory only. Do not
// authenticate its signer, return selectors, or execute any of its steps.
function historical(tokens,header,head) {
  const digest=value=>typeof value==='string' && hex.test(value);
  const integer=(n,min,max)=>Number.isSafeInteger(n) && n>=min && n<=max;
  let previous=null, parent=header.root, owner, totals;
  const seen=new Set([parent]);
  for (const [index,token] of tokens.entries()) {
    assert(typeof token==='string' && token.length<=2048 && /^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]{86}$/.test(token));
    const [data,sig]=token.split('.');
    const body=Buffer.from(data,'base64url');
    assert.equal(Buffer.from(sig,'base64url').toString('base64url'),sig);
    const fields=JSON.parse(body);
    assert.equal(Buffer.from(JSON.stringify(fields)).toString('base64url'),data);
    assert(Array.isArray(fields) && fields.length===6);
    const [version,generation,key,route,source,report]=fields;
    assert.equal(generation,header.build);
    assert(typeof key==='string' && key.length===87);
    const point=Buffer.from(key,'base64url');
    assert(point.length===65 && point[0]===4 && point.toString('base64url')===key);
    owner??=key;
    assert.equal(key,owner);
    assert.deepEqual(route,[index+1,tokens.length,head,previous]);
    assert(Array.isArray(source) && source.length===3);
    const [before,next,edits]=source;
    assert(before===parent && digest(next) && !seen.has(next));
    assert(Array.isArray(edits) && integer(edits.length,1,8));
    let slot=-1;
    for (const edit of edits) {
      assert(Array.isArray(edit) && edit.length===6);
      const [unit,fn,kind,width,first,count]=edit;
      assert(integer(unit,0,1) && integer(fn,0,65535) && integer(kind,0,3) &&
        integer(width,3,264) && integer(first,1,524287) && integer(count,2,65535));
      const position=unit*65536+fn;
      assert(position>slot);
      slot=position;
    }
    assert.equal(version,'kagiroi.city.compiler-step.'+(edits.some(e=>e[2]===3)?'v2':'v1'));
    assert(Array.isArray(report) && report.length===6 && report.every(n=>integer(n,1,1e9)));
    const [size,k,o,reduced,afterK,afterO]=report;
    assert(size<=1048576 && size>reduced && k>=afterK && o>=afterO && k+o>afterK+afterO && k+o<=1e9);
    if (totals) assert.deepEqual(report.slice(0,3),totals);
    totals=report.slice(3);
    previous=sha256(body);
    parent=next;
    seen.add(next);
  }
  assert.equal(parent,head);
}

// Check immutable file and header bindings before deciding whether the card
// belongs to a retired format. The layout comes from the storage reader,
// never from report.json. A current record cannot relabel itself as legacy.
export function receipt(id,build,{text,card,legacy=false},onlyRoot) {
  assert(typeof text==='string' && typeof legacy==='boolean');
  assert.equal(sha256(text),id);
  const report=JSON.parse(text);
  assert.equal(JSON.stringify(report),text);
  assert.equal(report.build,build);
  // A portfolio can coexist with other founders in the same archive.
  // Their contents must never become candidates for this founder.
  if (onlyRoot!==undefined && report.root!==onlyRoot) return null;
  const {events,head,card:stamp,...header}=report;
  const expected=runHeader({build,root:header.root},header.plan,header.width,header.rounds,header.base,header.from);
  if (legacy) {
    expected.schema='kagiroi.dawn.experiment.v1';
    delete expected.card_format;
  }
  assert.deepEqual(header,expected);
  assert(Array.isArray(events) && events.length>0 && events.length<=header.rounds &&
    typeof head==='string' && hex.test(head));
  assert(card===null || typeof card==='string' && Buffer.byteLength(card)<=pathLimit);
  assert.equal(stamp,card===null?null:sha256(card));
  let retired=false;
  if (card===null) {
    assert(!events.some(e=>e.winner),'missing signed decision');
  } else {
    const path=JSON.parse(card);
    assert(Array.isArray(path) && path.length>=2 && path.length<=17);
    assert.equal(JSON.stringify(path),card);
    if (legacy && path[0]==='kagiroi.city.compiler-route.v1') {
      historical(path.slice(1),header,head);
      retired=true;
    } else assert.equal(path[0],'kagiroi.city.compiler-route.v2');
  }
  return {header,events,head,card,legacy,retired};
}

export async function replay(pack,id,read) {
  return (await branch(pack,id,read)).selection;
}

// A transferable route must come from the same immutable bytes as the
// verified leaf. Never open the file a second time after checking ancestry.
export async function experimentPlan(pack,id,read) {
  const {selection,card}=await branch(pack,id,read);
  assert(!selection.legacy && typeof card==='string','expected a signed current experiment');
  return card;
}

// All tips refer to one immutable inventory. A prefix can be reused within
// this call only after replay, head validation and every required signature.
// The caller can name branch points, never supply a cached outcome.
export async function replayBranches(pack,tips,read,junctions) {
  assert(tips.length<=256 && junctions.size<=256);
  const prefixes=new Map();
  for (const key of junctions) prefixes.set(key,null);
  for (const {build,id} of tips) await branch({...pack,build},id,read,prefixes);
}

async function branch(pack,id,read,prefixes) {
  const chain=[];
  let cursor=id,build=pack.build,history=[],current;
  do {
    assert(typeof cursor==='string' && hex.test(cursor) && chain.length<16);
    const key=build+'/'+cursor;
    const prefix=prefixes?.get(key);
    if (prefix) {
      ({history,current}=structuredClone(prefix));
      break;
    }
    const row=receipt(cursor,build,await read(cursor,build));
    const {header}=row;
    assert.equal(header.root,pack.root,'archive founder mismatch');
    assert(!row.retired,'historical route cannot be inherited');
    chain.unshift({...row,key});
    cursor=header.base;
    build=header.from??build;
  } while (cursor!==null);
  assert(chain.length && chain.reduce((n,r)=>n+r.events.length,history.length)<=16);
  if (!history.length) current=pack.founder;
  for (const row of chain) {
    const {header,events,head,card}=row;
    if (history.length) assert.equal(history.at(-1).traffic.width,header.width);
    for (const [i,event] of events.entries()) {
      const previous=parentOf(history,!i && header.from);
      assert.equal(event.traffic?.width,header.width);
      checkPlan(header.plan,event,previous);
      const next=await recheck(pack.founder,current,pack.topology,event,[]);
      history.push(event);
      if (next) current=next;
    }
    assert(events.length===header.rounds || !events.at(-1).winner);
    assert.equal(head,await identity(current));
    const decisions=history.filter(e=>e.winner);
    if (!decisions.length) assert.equal(card,null);
    else {
      assert(card!==null,'missing signed lineage');
      await checkCard({...pack,build:header.build},card,decisions,head);
    }
    if (prefixes?.has(row.key)) prefixes.set(row.key,structuredClone({history,current}));
  }
  const {legacy,card}=chain.at(-1);
  return {selection:{id,build:pack.build,head:await identity(current),pair:current,history,legacy},card};
}

export function summarize(events) {
  return events.map(({base,traffic,candidates,winner,advice,stop,search})=>{
    const chosen=candidates.find(c=>c.id===winner);
    return {parent:base.id,width:traffic.width,advice,search,selected:chosen?.mode??null,
      winner,stop:stop??(winner?null:'no_eligible_choice'),
      input_steps:base.typing.steps,bytes:base.bytes,
      alternatives:candidates.map(r=>({mode:r.mode,id:r.id,changed:r.patch.length,
        fewer_input_steps:base.typing.steps-r.typing.steps,fewer_bytes:base.bytes-r.bytes,
        reasons:r.reasons,selected:r.id===winner}))};
  });
}
