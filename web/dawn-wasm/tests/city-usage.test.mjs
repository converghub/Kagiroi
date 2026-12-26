import test from 'node:test';
import assert from 'node:assert/strict';
import {learnKana,choicesFor} from '../site/city/kana.mjs';
import {learningKey} from '../site/city/kana-learning.mjs';
import {usageKey,dailyTrace,daySummary} from '../site/city/usage-trace.mjs';

function device() {
  const db=new Map(),events=[];
  const storage={
    getItem:name=>db.get(name)??null,
    setItem:(name,raw)=>db.set(name,raw),
    removeItem:name=>db.delete(name)
  };
  let d=20000,access=true;
  const options={store:()=>storage,writable:()=>access,day:()=>d,later:f=>events.push(f)};
  return {db,storage,options,events,toggle:b=>access=b,move:n=>d+=n,
    later:()=>events.splice(0).forEach(fn=>fn())};
}
const build='a'.repeat(64);
const id=i=>'fe67793c-07b2-4ffc-8229-'+String(i).padStart(12,'0');
function boot(dev,i=1) {
  const metrics=dailyTrace(dev.options);
  metrics.start(build,id(i),127.81,2**20,2**21);
  return metrics;
}
test('Dawn keeps no candidate counts by default; only bounded numbers of a confirmed choice are stored',()=>{
  const dev=device(),learn=learnKana(dev.options);
  learn.restore();
  const rank=s=>choicesFor(s,learn);
  const pair=rank('こうしん');
  assert.equal(pair.group,rank('koushin').group);
  assert.equal(learn.remember(pair.group,1),false);
  assert.equal(dev.db.size,0);
  assert(learn.enable());
  assert.equal(rank('私は書いていない').group,undefined);
  assert(learn.remember(pair.group,1));
  assert(learn.remember(pair.group,1));
  assert.deepEqual(rank('コウシン').options.slice(0,4),['交信','更新','行進','後進']);
  const next=learnKana(dev.options);
  next.restore();
  assert.equal(choicesFor('koushin',next).options[0],'交信');
  for(let i=0;i<100;i++)assert(next.remember(pair.group,3));
  const text=dev.db.get(learningKey);
  assert.match(text,/^[0-9,\[\]]+$/);
  assert(JSON.parse(text)[1].flat().every(n=>n<=32));
  assert(next.clear());
  assert.equal(dev.db.size,0);
  assert.equal(choicesFor('koushin',next).options[0],'更新');
});
test('read-only, bad records, time regression and stale handles cannot overwrite device history',()=>{
  const dev=device();
  dev.toggle(false);
  const first=boot(dev);
  assert(!first.enable());
  dev.toggle(true);
  assert(first.enable());
  const base=dev.db.get(usageKey);
  dev.move(-1);
  const second=boot(dev,2);
  assert(!second.inspect().enabled && second.inspect().reason);
  assert.equal(dev.db.get(usageKey),base);
  dev.move(1);
  const stable=boot(dev,3);
  for(const raw of ['[]','"本文"',base.replace(build,'private'),base.replace('1278','-1'),
      base.replace('1048576','123'),base.replace('[1,null,','[1,{},'),base.replace('[],[],[]','[],[],[7]')]) {
    assert.notEqual(raw,base);
    dev.db.set(usageKey,raw);
    const other=boot(dev,4);
    assert(!other.inspect().enabled && other.inspect().reason);
    assert(!other.enable());
    assert.equal(dev.db.get(usageKey),raw);
  }
  stable.choice(0,3);
  dev.later();
  assert(!stable.inspect().enabled && !stable.clear());
  const bad=boot(dev,5);
  assert(bad.clear());
  assert.equal(dev.db.size,0);
  dev.options.store=()=>{throw Error();};
  const missing=boot(dev,6);
  assert(!missing.inspect().available && !missing.enable() && !missing.clear());
  assert.equal(daySummary(missing.inspect().rows,20000).bytes,3145728);
});
