import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { letterBundle } from './letter-bundle-fixture.mjs';
import { checkReturn, issue, issueReturn, localIdentity, newKey, tokenLimit, verifyLetter } from '../site/city/letters-wire.mjs';
import { build as compile } from '../site/city/updater-builder.mjs';
import { reference, resolveOffer } from '../site/city/update-links.mjs';

// Generated fixture measurements exercise the protocol, never performance.
const sha=(text,format='hex')=>createHash('sha256').update(text).digest(format);
const tasks=Array.from({length:4},(_,i)=>'sha256-'+sha(String(i),'base64'));
const bundle=await letterBundle(Object.fromEntries(tasks.map((integrity,i)=>
  ['app'+i,{integrity,size:100,gzip:{size:64}}])));
const {build}=bundle;
async function author() {
  const pair=await newKey();
  return [{...await localIdentity(pair),build},pair.privateKey];
}
const [a,b,c]=await Promise.all([author(),author(),author()]);
const hint={v:1,rawBelow:100,retry:true,reuse:false};
const better={...hint,reuse:true};
const trial=()=>({run:crypto.randomUUID(),plan:1,author:'resident',before:9,after:4,samples:132,pixels:true});
const verify=token=>verifyLetter(token,build);
const original=await issue(...a,3,'offer',null,trial(),hint);
const source=await verify(original);
const link={letter:source.digest,parent:(await compile(hint,2)).spec.hash,child:(await compile(better,4)).spec.hash};
const branchToken=await issue(...b,1,'offer',null,trial(),better,link);
const branch=await verify(branchToken);
const data={branch:branch.digest,parent:(await compile(hint,4)).spec.hash,result:link.child,
  previous:5,generation:7,tasks,generate:[[400,300],[310,399]],deliver:[[150,200],[165,139]]};
const note=await issueReturn(...a,source,data);
const receipt=await verify(note);
const revokedB=await issue(...b,2,'withdraw',branch.digest,null,null);

test('only the original signer can bind two live offers to the locally regenerated result',async t=>{
  t.mock.method(WebAssembly,'compile',()=>assert.fail('reading a report must not run code'));
  const widths=await checkReturn(source,branch,receipt);
  assert.deepEqual(widths,{name:source.name,parentWidth:2,childWidth:4,before:4,after:4});
  assert.equal(receipt.kind,'return');
  assert.equal(receipt.trial,undefined);
  assert.equal(receipt.hint,undefined);
  assert.deepEqual(receipt.report,data);
  assert(Object.isFrozen(receipt.report.generate[0]));
  assert.throws(()=>reference(receipt));
  assert.throws(()=>reference({...branch,retired:true}));
  assert.throws(()=>resolveOffer([{...branch,retired:true}],reference(branch),better));
  assert(note.length>2048 && note.length<=tokenLimit);
  await assert.rejects(verifyLetter(note,'0'.repeat(64)),/別の版/);
  const [body,sig]=note.split('.');
  const tampered=Buffer.from(body,'base64url').toString().replace('399','398');
  await assert.rejects(verify(Buffer.from(tampered).toString('base64url')+'.'+sig),/署名/);
  const another=await verify(await issue(...a,5,'offer',null,trial(),hint));
  const other=await verify(await issue(...b,3,'offer',null,trial(),better,link));
  for (const args of [[another,branch,receipt],[branch,source,receipt],[source,other,receipt],
    [source,branch,source],[source,branch,await verify(revokedB)]])
    await assert.rejects(checkReturn(...args));
  await assert.rejects(issueReturn(...c,source,data));
  const foreign=await issueReturn(...c,{...source,id:c[0].id},data);
  await assert.rejects(checkReturn(source,branch,await verify(foreign)));
  for(const change of [{branch:'1'.repeat(64)},{result:'2'.repeat(64)},{parent:'3'.repeat(64)}]) {
    const forged=await verify(await issueReturn(...a,source,{...data,...change}));
    await assert.rejects(checkReturn(source,branch,forged));
  }
  const same=await verify(await issue(...b,3,'offer',null,trial(),hint,{...link,child:data.parent}));
  const samePlan=await verify(await issueReturn(...a,source,{...data,branch:same.digest,result:link.parent}));
  await assert.rejects(checkReturn(source,same,samePlan),/変更/);
});
