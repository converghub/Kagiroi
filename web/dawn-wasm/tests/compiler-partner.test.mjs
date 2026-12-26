import {test} from 'node:test';
import assert from 'node:assert/strict';
import {ask,focus,priority,matchAdvice} from '../site/compiler/partner.mjs';

const local={origin:'http://127.0.0.1:1456'};
const sample={kernel:101,kernelSites:2,kernelGain:10,orchestrator:20,orchestratorSites:1,orchestratorGain:1};
const advice={focus:'kernel',priority:'input',observation:sample};
const idea={actor:'apple',...advice};
const reply=(object,changes={})=>{
  const body=JSON.stringify(object);
  return new Response(body,{headers:{'Content-Type':'application/json','Content-Length':String(body.length),...changes}});
};

test('six measures go once to this loopback server, and its answer can add nothing to them',async ()=>{
  let calls=0;
  const send=(url,opts)=>{
    calls++;
    assert.equal(url.href,local.origin+'/__kagiroi_local__/residents/compiler');
    assert.equal(opts.redirect,'error');
    assert.equal(opts.mode,'same-origin');
    assert.equal(opts.referrerPolicy,'origin');
    assert.equal(opts.credentials,'omit');
    assert.deepEqual(JSON.parse(opts.body),sample);
    const reverse=obj=>Object.fromEntries(Object.entries(obj).reverse());
    return reply(reverse({...advice,observation:reverse(sample)}));
  };
  for (const origin of ['https://127.0.0.1:1456','http://localhost:1456','https://unrelated.invalid'])
    await assert.rejects(ask('apple',sample,{origin},send));
  await assert.rejects(ask('apple',{...sample,note:0},local,send));
  assert.equal(calls,0);
  assert.deepEqual(await ask('apple',sample,local,send),idea);
  assert.equal(calls,1);
  const bad=[{}, {...advice,command:'exec'},{...advice,actor:'human'},
    {...advice,focus:['kernel']},{...advice,priority:'constructor'},
    {...advice,observation:{...sample,kernelGain:4}}];
  for (const k of Object.keys(sample)) bad.push({...advice,observation:{...sample,[k]:sample[k]+1}});
  for (const result of bad) await assert.rejects(ask('apple',sample,local,()=>reply(result)));
  for (const headers of [{'Content-Type':'text/plain'},{'Content-Length':'4097'},{'Content-Length':'abc'}])
    await assert.rejects(ask('apple',sample,local,()=>reply(advice,headers)));
  assert.throws(()=>matchAdvice({...idea,url:'123'},sample));
});
