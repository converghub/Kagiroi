import assert from 'node:assert/strict';
import test from 'node:test';
import { parseTool, compileTool, suggestions, portableRequest } from '../site/city/craft-program.mjs';
import { newKey, localIdentity, issueRecipe, verifyRecipe, verifyLetter } from '../site/city/letters-wire.mjs';
import { reviewTool } from '../site/city/craft-review.mjs';
import { nextTool, openTools } from '../site/city/craft-store.mjs';

test('neither a request nor changed bytes can name a counter, invoke code or widen the scope',()=>{
  for(const request of [null,' ','メモを保存して','更新の結果=秘密+取得','結果=fetch(秘密)','X=1+1','X=値/0',
    'X=値+(1','X=値)(','X=値++値','X=値*','X=値/0.000000001','X=値*1e9','X=値+送信',
    '結果=a+b+c+d+e+f+g+h+i','X='+('値+'.repeat(25))+'値','結果=1+'+'a'.repeat(145)]) {
    assert.throws(()=>compileTool(request),undefined,String(request));
  }
  const requests=[...suggestions,'差=幅-高さ-厚さ','配賦=総量/(部数+追加分)*1.25',
    '更新の工程別=(取得+コンパイル)/検証が0.000001を超えたら教えて',
    '合計=値'+'+999999999'.repeat(12)+'が80を超えたら教えて'];
  for(const text of requests) {
    const compiled=compileTool(text);
    reviewTool(compiled);
    const {plan,fingerprint}=compiled;
    for(const i of [0,8,12,Math.floor(fingerprint.length/4),fingerprint.length/2-2]){
      const corrupted=Buffer.from(fingerprint,'hex');
      corrupted[i]^=1;
      assert.throws(()=>reviewTool({plan,fingerprint:corrupted.toString('hex')}));
    }
    assert.throws(()=>reviewTool({plan,fingerprint:fingerprint+'00'}));
  }
  const {plan,fingerprint}=compileTool('合計=単価*個数+送料');
  for(const request of ['合計=単価*(個数+送料)','合計=個数*単価+送料','合計=単価*個数-送料']) {
    assert.throws(()=>reviewTool({plan:{...plan,request},fingerprint}));
  }
  assert.throws(()=>reviewTool({plan:{...plan,fields:['fetch']},fingerprint}));
  const falsePlan={...plan,postfix:['単価','個数','送料','+','*']};
  assert.throws(()=>reviewTool({plan:falsePlan,fingerprint:compileTool('合計=単価*(個数+送料)').fingerprint}));
});

test('a signed recipe crosses cities without user labels, measurements or executable bytes',async()=>{
  const pair=await newKey(),build='1'.repeat(64);
  const owner={...await localIdentity(pair),build};
  const text='社内費用=社内単価*個数+配送料';
  const card=await issueRecipe(owner,pair.privateKey,text,'owner',null);
  const raw=Buffer.from(card.split('.')[0],'base64url').toString('utf8');
  assert(!/社内|個数|配送料|0061736d/.test(raw));
  const imported=await verifyRecipe(card,build);
  assert.equal(imported.id,owner.id);
  assert.equal(compileTool(imported.request).fingerprint,compileTool(text).fingerprint);
  const successor=await issueRecipe(owner,pair.privateKey,suggestions[2],'resident',imported.digest);
  const child=await verifyRecipe(successor,build);
  assert.equal(child.parent,imported.digest);
  assert.deepEqual(parseTool(child.request).fields,['verify','compile']);
  const tamper=Buffer.from(raw.replace('入力2','入力1')).toString('base64url')+'.'+card.split('.')[1];
  await assert.rejects(verifyRecipe(tamper,build));
  await assert.rejects(verifyRecipe(card,'2'.repeat(64)));
  await assert.rejects(verifyLetter(card,build));
  await assert.rejects(issueRecipe(owner,pair.privateKey,'X=1+fetch()','owner',null));
});

test('restoration regenerates the exact code and rejects silently expanded grants',()=>{
  const first=nextTool(null,compileTool(suggestions[0]),'owner',null);
  const monitor=nextTool(first,compileTool(suggestions[2]),'resident',null);
  const restored=openTools(nextTool(monitor,null));
  assert.equal(restored.revision,3);
  assert.deepEqual(restored.current.record.scope,[]);
  assert.deepEqual(restored.previous.record.scope,['verify','compile']);
  assert.equal(restored.current.compiled.run([9,3]).n,27);
  for (const mutate of [s=>s.current.scope.push('fetch'),s=>s.previous.code+='01',
    s=>s.current.authorization_mode='trust',s=>s.current.nope=1,s=>s.revision=0,s=>s.current.request='x=x+y']) {
    const state=JSON.parse(monitor);
    mutate(state);
    assert.throws(()=>openTools(JSON.stringify(state)));
  }
  assert.throws(()=>nextTool(null,compileTool(suggestions[0]),'visitor',null));
  assert.throws(()=>nextTool(first,null));
  assert.equal(openTools(null).current,null);
});
