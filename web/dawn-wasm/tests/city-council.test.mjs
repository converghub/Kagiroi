import assert from 'node:assert/strict';
import test from 'node:test';
import { councilReview, openCouncil, planPreview } from '../site/city/council-model.mjs';

const prior = 'c'.repeat(64);
function meeting(initialExcluded = [0, 0]) {
  return { id:'d'.repeat(64), data:{ schema:'kagiroi.dawn.morning.v2', role:'diagnostic_fallback',
    direct_merge:false, acceptance_eligible:false, release_proof:false,
    generation:1, initialHigh:1, initialExcluded, initial:'// KGLS1 ', initialDigest:prior,
    report:[{ action:'boot', parent:1, generation:1, source:prior, runs:[{}] }] } };
}
function trial() {
  const r=meeting();
  const offers=[9,17,5].map(n=>'// KGLS2 \nkagiroi_transfer_plan:\n'+planPreview([0,0],1,n)+'\nret\n');
  const runs=[0,0,9,17,5,5,17,9,0].map(n=>({order:[0,n], total:n?950:1000, ticks:[100,n?450:500],
    gap:n===5?68:40,rss:n===17?65538:1}));
  r.data.report.push({action:'round',site:1,offers,excluded:[0,0],runs,parent:1,
    generation:2,source:'e'.repeat(64),program:offers[0],winner:0,scores:[[950,950],[65535,65535],[65535,65535]]});
  return r;
}
const reply=text=>text.split('\n').at(-1).replace('〈整数〉','7');
test('an outside participant sees no private fact and answers once, exactly, in this meeting',()=>{
  const plan=councilReview(trial()), session=openCouncil(plan);
  session.propose(8);
  assert.throws(()=>session.propose(1));
  for(const actor of ['muse','codex','claude']) {
    const old=reply(session.invite(actor)), current=reply(session.invite(actor));
    assert.throws(()=>session.accept(old));
    assert.throws(()=>openCouncil(plan).accept(current));
    assert.equal(session.accept(current),actor);
    assert.throws(()=>session.accept(current));
    assert.throws(()=>session.invite(actor));
  }
  const result=JSON.parse(session.exportChoice('claude'));
  assert.deepEqual(result,{schema:'kagiroi.transfer.advice.v1',parent:'e'.repeat(64),choice:4,
    participants:[{actor:'local',exponent:13},{actor:'human',exponent:8},
      ...['muse','codex','claude'].map(actor=>({actor,exponent:7}))]});
  session.withdraw('claude');
  assert.throws(()=>session.exportChoice('claude'));
  assert.throws(()=>session.withdraw('local'));
  const r=trial();
  r.data.report[1].note='unsaved';
  const s=openCouncil(councilReview(r));
  const ticket=s.invite('muse'), ok=reply(ticket);
  assert.doesNotMatch(ticket,/unsaved|KGLS|[a-f0-9]{64}/);
  for(const bad of [null,'',ok.replace('muse','human'),ok.replace('muse','local'),
    ok.replace(':7',':0'),ok.replace(':7',':7.0'),ok.replace(':7',':7,"exponent":7'),
    ok.replace(':7',':"7"'),ok.replace(':7',':18'),ok.replace(':7',':7,"op":"exec"'),
    ok.replace('actor','act\\u006fr'),ok+' '.repeat(513)]) assert.throws(()=>s.accept(bad));
  assert.equal(s.accept(ok),'muse');
});
