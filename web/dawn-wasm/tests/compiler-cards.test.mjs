import assert from 'node:assert/strict';
import { signFixture } from './letters-test-key.mjs';
import test from 'node:test';
import {compilerEnvelope,issueCompiler,localIdentity,newKey,verifyLetter,verifyRecipe,
  cadEnvelope,openCircuit} from '../site/city/letters-wire.mjs';
import {expand,invitation,openPath,packagePath,pathLimit,readPath} from '../site/compiler/cards.mjs';

const hash=i=>i.toString(16).padStart(64,'0');
const build=hash(100), pair=await newKey(), other=await newKey();
const owner={...await localIdentity(pair),build},second={...await localIdentity(other),build};
const before=i=>({id:hash(i),bytes:170000-51*i,totals:{kernel:100000-41*i,orchestrator:11500-2*i}});
const patch=[{name:'kernel',index:5,kind:'block',width:10,at:[20,35],expression:'local work'},
  {name:'orchestrator',index:9,kind:'entry',width:12,at:[1,30,60]}];
const edits=[[0,5,0,10,20,2],[1,9,1,12,1,3]];
function sample(i) {
  const base=before(i), next=before(i+1);
  return {state:'selected',receipt:{from:base.id,to:next.id,boot:'private-boot'},
    at:134559888, evidence:{base,winner:next.id,candidates:[
      {...next,patch,parent:base.id,reasons:[],typing:{secret:'秘密'},samples:[{work:79.8}]},
      {id:hash(200+i),note:'私の作業メモ'}]}};
}
const rows=[sample(0),sample(1),sample(2)];
const pack=(rows,signal=new AbortController().signal)=>packagePath(owner,pair.privateKey,rows,signal);
const text=await pack(rows),route=await readPath(text,build);
const [version,a,b,c]=JSON.parse(text);
const decoded=token=>JSON.parse(Buffer.from(token.split('.')[0],'base64url'));
const chain=(...items)=>JSON.stringify([version,...items]);
const letter=items=>readPath(chain(...items),build);
const signed=(step,source,report)=>issueCompiler(owner,pair.privateKey,step,source,report);

test('only an ordered rebuild recipe and six fixed counts leave a selected lineage',async()=>{
  assert.equal(version,'kagiroi.city.compiler-route.v2');
  const file=await openPath(new File([text],'work.kagiroi'),build);
  assert.deepEqual(file,{text,route});
  assert.equal(pair.privateKey.wrappingKey.extractable,false);
  for (const [i,step] of route.entries()) {
    const n=i+1;
    const expected=[i+1,3,hash(3),route[i-1]?.digest??null];
    const cost=j=>[170000-51*j,100000-41*j,11500-2*j];
    assert.deepEqual(decoded(step.token),['kagiroi.city.compiler-step.v3',build,owner.key,expected,
      [hash(i),hash(n),edits],[...cost(i),...cost(n)]]);
    assert.equal(step.id,owner.id);
    assert.equal(step.name,owner.name);
    assert(Object.isFrozen(step.source[2][1]) && Object.isFrozen(step.report) && Object.isFrozen(step.route));
    assert.deepEqual(expand(step.source[2],[patch[1],patch[0]]),patch);
    assert.throws(()=>expand(step.source[2],[...patch,patch[1]]));
    assert.throws(()=>expand(step.source[2],patch.slice(0,1)));
    const visit=await invitation(step.token,build);
    assert.equal(visit.city,step.id);
    assert.equal(visit.digest,step.digest);
  }
  assert.equal((await readPath(await pack([rows[0],{state:'returned'},rows[1]]),build)).length,2);
});

test('signed steps are refused outside their route, build, canonical form and fixed schema',async ()=>{
  for(const parts of [[],[a],[a,b],[c,b,a],[a,a,c],[a,b,b],[a,b,c,c]])
    await assert.rejects(letter(parts));
  const {source,report,route:link}=route[1];
  const forged=await issueCompiler(second,other.privateKey,link,source,report);
  for (const bad of [forged,await signed([2,3,hash(3),hash(4)],source,report),
     await signed(link,[hash(6),hash(2),edits],report),
     await signed(link,source,[report[0]+1,...report.slice(1)])]) {
    const prev=(await compilerEnvelope(bad,build)).digest;
    const tail=await signed([3,3,hash(3),prev],route[2].source,route[2].report);
    await assert.rejects(letter([a,bad,tail]));
  }
  await assert.rejects(pack([]));
  await assert.rejects(pack([rows[0],rows[2]]));
  await assert.rejects(pack([{...rows[0],receipt:rows[1].receipt}]));
  await assert.rejects(pack(rows,AbortSignal.abort()));
  const max=Array.from({length:16},(_,i)=>sample(i));
  const large=await pack(max);
  assert(large.length>32896 && large.length<=pathLimit);
  assert.equal((await openPath(new File([large],'sixteen.kagiroi'),build)).route.length,16);
  await assert.rejects(readPath(large.replace(version,'kagiroi.city.compiler-route.v1'),build));
  await assert.rejects(pack([...max,sample(16)]));
  for (const fn of [verifyLetter,verifyRecipe,cadEnvelope,openCircuit])
    await assert.rejects(fn(a,build));
  await assert.rejects(readPath(text,hash(101)));
  const [payload,sig]=a.split('.');
  const bad=sig[0]==='a'?'b':'a';
  await assert.rejects(compilerEnvelope(payload+'.'+bad+sig.slice(1),build));
  const raw=decoded(a);
  for (const value of [JSON.stringify([...raw,{secret:'private'}]),JSON.stringify(raw,null,1)]) {
    const bytes=Buffer.from(value);
    const signature=await signFixture(pair,bytes);
    const token=bytes.toString('base64url')+'.'+Buffer.from(signature).toString('base64url');
    await assert.rejects(compilerEnvelope(token,build));
  }
  for(const value of [' '+text,text+' ','\ufeff'+text,'[]',new Uint8Array([0xff])])
    await assert.rejects(openPath(new File([value],'ignored'),build));
  let calls=0;
  await assert.rejects(openPath({size:pathLimit+1,arrayBuffer(){calls++;}},build));
  assert.equal(calls,0);
  {
    const {route,source,report}=await compilerEnvelope(a,build);
    const [parent,id]=source;
    for(const sites of [[],[...edits,edits[0]],edits.toReversed(),[[...edits[0],'Wasm']],
      [[1,0,0,1,1,3]],[[2,0,0,8,1,3]],[[1,-0,0,8,1,3]],[[1,0,0,8,1,1]],
      [[1,0,0,8,'2',3]],Array.from({length:9},(_,i)=>[0,i,1,5,1,2])])
      await assert.rejects(signed(route,[parent,id,sites],report));
    for (const bad of [[1,1,1,1,1,1],[2,1,2,1,1,2],[3,2,4,1,3,1],[2,1,4,1.5,1,3],
      [4,3,1,3,2,0],[4,3,2,3,2,1,'text']])
      await assert.rejects(signed(route,source,bad));
    await assert.rejects(signed([1,1,hash(8),null],source,report));
  }
});
