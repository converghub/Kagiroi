import assert from 'node:assert/strict';
import test from 'node:test';
import { createHash } from 'node:crypto';
import { checkMorning,morningTotals } from '../site/city/morning-model.mjs';
import { morningEdition } from '../site/city/morning-edition.mjs';
import { councilReview,openCouncil } from '../site/city/council-model.mjs';
import { inventions } from '../site/city/landmarks.mjs';

function seal(data) {
  const content=JSON.stringify(data);
  return {content,digest:createHash('sha256').update(content).digest('hex')};
}

const editions=JSON.parse(morningEdition.content);
const earlier={...editions.history[2],history:editions.history.slice(0,2)};
const latest=seal(Object.fromEntries(Object.keys(earlier).sort().map(k=>[k,earlier[k]])));
assert.equal(latest.digest,'85870ccf4941d4d95e88fabee2092a8c2750ac51a0e90bb9255dfef6681c0a60');

// Preserve the earlier edition and all of its negative checks byte for byte.
const envelope=seal(JSON.parse(latest.content).history[0]);
assert.equal(envelope.digest,'38c193db8d842fa504e2317a4d4ffea04c121cd71b853420db1e87d9a305b03e');

function reseal(edit,base=envelope) {
  const value=JSON.parse(base.content);
  edit(value.report,value);
  return seal(value);
}

test('the retained 27-boot edition recounts both orders, unselected trials and three recoveries',async()=>{
  const record=await checkMorning(envelope);
  const {report}=record.data;
  assert.deepEqual(morningTotals(report),{attempts:6,adopted:1,rejected:5,repairs:1,restored:3,boots:27,frames:6525});
  assert.deepEqual(report[1].scores,[[898,425],[430,945],[932,1450]]);
  assert.equal(report[1].winner,0);
  assert.equal(report[3].winner,null);
  assert.deepEqual(record.excluded,[131712,131616]);
  assert.equal(record.high,19);
  assert.equal(record.boots,27);
  assert.deepEqual(inventions(record.inventions.map(({id,kind,generation})=>({id,kind,generation})))
    .map(i=>[i.kind,i.generation]),[['repair',16],['backup',14]]);
  assert.doesNotMatch(morningEdition.content,/"(commit|previous|began|end)":["\d][a-f0-9]{12}/);
  assert.doesNotMatch(envelope.content,/\/Users|\/Volumes|\.img|\.mp4|klog2|nonce|draft|input_batches|pid|\.patch/);
  const review=councilReview(record);
  assert.equal(review.generation,16);
  assert.deepEqual(JSON.parse(openCouncil(review).exportChoice('local')),{
    schema:'kagiroi.transfer.advice.v1',parent:report[2].source,
    participants:[{actor:'local',exponent:13}],choice:0
  });
});

test('periods join in order, by build number, date and selector',async()=>{
  const {periods,data}=await checkMorning(latest);
  assert.deepEqual(periods.map(p=>p.build),[1,2,3]);
  assert.deepEqual(data.report.map(e=>e.date),data.report.map(e=>e.date).sort());
  for (const edit of [
    value=>value.build=4,
    value=>value.history[1].build=1,
    value=>value.report[0].date='2026-12-13',
    value=>value.inherited.selector='0'.repeat(64),
  ]) await assert.rejects(checkMorning(reseal((_,value)=>edit(value),latest)),edit.toString());
});

test('a resealed edition with a severed trial, false claim or different circuit is refused',async ()=>{
  await assert.rejects(checkMorning({...envelope,content:envelope.content+' '}));
  for (const edit of [
    (_,value)=>value.acceptance_eligible=true,
    (_,value)=>value.release_proof=true,
    (_,value)=>value.direct_merge=true,
    (_,value)=>value.initial+=' ',
    r=>r[1].runs[2].id=r[0].runs[0].id,
    r=>r[5].owner=r[3].owner,
    r=>r[1].runs[2].order.reverse(),
    r=>r[1].runs[5].source=r[1].runs[3].source,
    r=>r[1].runs[8].hz++,
    r=>r[1].runs[2].joint++,
    r=>r[1].runs[2].rss+=800000,
    r=>r[1].runs[2].gap=5000,
    r=>r[1].runs[6].blinks=1,
    r=>r[1].runs[2].ticks[1]+=20000,
    r=>r[1].runs[9].active++,
    r=>r[1].runs.pop(),
    r=>r[1].offers[1]+='nop\n',
    r=>r[1].winner=1,
    r=>r[1].scores[1][0]--,
    r=>r[2].observed=r[2].expected,
    r=>r[2].failed=r[2].program,
    r=>r[2].runs[0].transitions[2].microseconds=null,
    r=>r[3].excluded[1]=0,
    r=>r[3].winner=0,
    r=>r[3].program=r[3].offers[0],
    r=>r[4].runs[0].replayed=0,
    r=>r[5].runs[0].transitions[0].generation--,
    r=>r[5].runs[0].transitions[1].recovered=false,
    r=>r[4].date='2026-12-13',
    r=>r[4].date='2026-12-32',
    r=>r[4].took=-1,
    r=>r[4].took=null,
    (_,value)=>value.build=0,
    r=>r[3].adviceIndex=0,
  ]) await assert.rejects(checkMorning(reseal(edit)),edit.toString());
  for (const edit of [
    e=>e.synthesis.used_parent=false,
    e=>e.synthesis.minimum++,
    e=>e.synthesis.circuit='0'.repeat(64),
    e=>e.synthesis.distances='1'.repeat(64),
    e=>e.synthesis.alternatives[1]++,
    e=>e.synthesis.selected=(e.synthesis.selected+1)%3,
    e=>e.synthesis.equations--,
    e=>e.synthesis.direct--,
    e=>e.synthesis.problem^=1,
    e=>e.synthesis.added^=1,
    e=>e.synthesis.memo='private',
    e=>delete e.synthesis,
    e=>e.runs.shift(),
    e=>e.runs.pop(),
    e=>e.runs[0].transitions[0].generation--,
    e=>e.runs[1].joint--,
    e=>e.runs[0].source=e.runs[0].proof,
    e=>e.runs[0].cold--,
    e=>e.runs[0].rollbacks++,
    e=>e.parent--,
    e=>delete e.patch,
    e=>e.action='boot',
    e=>e.adviceIndex=0,
    e=>e.program=e.program.replace(/\/\/ circuit .+\n/,'').replace('KGLS3','KGLS2'),
    e=>e.program=e.program.replace(/(\/\/ circuit \d+ \d+ \d+ \d+ \d+ )../,'$1ff'),
  ]) {
    const changed=reseal(r=>{
      const e=r.at(-1);
      const before=e.program;
      edit(e);
      if(e.program===before) return;
      e.source=createHash('sha256').update(e.program).digest('hex');
      for(const d of e.runs) d.source=e.source;
    },latest);
    assert.notEqual(changed.digest,latest.digest);
    await assert.rejects(checkMorning(changed),edit.toString());
  }
});
