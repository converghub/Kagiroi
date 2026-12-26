import {test} from 'node:test';
import assert from 'node:assert/strict';
import {initial,createTask} from '../site/workspace.mjs';
import {brief,changeShelf,confirmsChange,openShelf,packShelf} from '../site/documents.mjs';

const note = text=>({...initial(),note:text, ...createTask('未完了の項目を数えるパネルを作って')});
const old = {revision:8,current:note('第二稿'),previous:note('初稿')};
const shelf = openShelf(old,undefined);
const again = value=>{
  const {active,catalog} = packShelf(value);
  return openShelf(structuredClone(active),structuredClone(catalog));
};
const operate = (s,op,fields={})=>changeShelf(s,{op,revision:s.revision,...fields},123+s.revision);
const write = (s,state,caret=0)=>operate(s,'save',{state,caret});
const move = (s,kind,options={},state=s.documents[0].current)=>
  operate(s,'documents',{action:{kind,save:false,caret:0,title:'',from:s.documents[0].id,...options},state});
test('old active pair migrates only at the first write and its panel and revision survive',()=>{
  assert.deepEqual(packShelf(shelf).active,old);
  assert.deepEqual(again(shelf),shelf);
  const b = move(shelf,'create',{title:'別紙',caret:2});
  assert.equal(b.documents[0].current.task,null);
  const b2 = write(write(b,note('B1')),note('B2'),1);
  const a = move(again(b2),'switch',{id:1,caret:1});
  assert.equal(a.documents[0].caret,2);
  assert.deepEqual(a.documents[0].current,old.current);
  const a2 = operate(a,'restore');
  assert.deepEqual(a2.documents[0].current,old.previous);
  const back = move(again(a2),'switch',{id:2});
  assert.equal(back.documents[0].caret,1);
  assert.deepEqual(operate(back,'restore').documents[0].current,note('B1'));
  assert.deepEqual(again(back),back);
  const {active,catalog} = packShelf(back);
  assert.equal(openShelf({...active,revision:active.revision+1,current:note('')},catalog).documents[0].caret,0);
});
test('unsaved edits can be kept while filing or moved atomically without replacing history',()=>{
  const input = note('第三稿');
  const named = move(shelf,'rename',{id:1,title:'  名前 '},input);
  assert.equal(named.documents[0].title,'名前');
  assert.deepEqual(named.documents[0].current,old.current);
  assert.throws(()=>move(named,'create',{},input),/未保存/);
  const saved = move(named,'create',{save:true,caret:3},input);
  assert.deepEqual(saved.documents[1].current,input);
  assert.deepEqual(saved.documents[1].previous,old.current);
  const restored = again(move(named,'protect-restore',{caret:3},input));
  assert.deepEqual(restored.documents[1].current,input);
  assert.deepEqual(restored.documents[0].current,old.previous);
  assert.deepEqual(operate(restored,'restore').documents[0].current,old.current);
  assert.deepEqual(packShelf(shelf).active,old);
});
test('damaged shelves, invalid titles, old writes, stale selections and partial receipts are refused',()=>{
  const next = move(shelf,'create');
  const {active,catalog} = packShelf(next);
  for (const change of [
    s=>s.revision++,s=>s.others[0].id=2,s=>s.others[0].id=0,s=>s.head.id=3,s=>s.head.archived=true,
    s=>s.head.caret=9,s=>s.head.pinned=0,s=>s.others[0].title='\n',s=>s.others[0].current.task.kind='summary',
    s=>s.others[0].previous=undefined,s=>s.head.modified=-1,s=>s.schema=2,
  ]) {
    const bad = structuredClone(catalog);
    change(bad);
    assert.throws(()=>openShelf(active,bad));
  }
  assert.throws(()=>openShelf(undefined,catalog));
  assert.throws(()=>operate(next,'save',{revision:8,state:note('wrong')}),/保存世代/);
  assert.throws(()=>move(next,'switch',{from:1,id:1}));
  assert.throws(()=>move(next,'archive',{id:2,value:true}));
  assert.throws(()=>move(next,'create',{title:'x'.repeat(81)}));
  const expected = {next,editor:next.documents[0].current};
  const response = {...brief(next),entry:brief(next).document,shelf:again(next)};
  assert(confirmsChange(expected,response));
  assert(!confirmsChange(expected,{...response,state:note('wrong')}));
  assert(!confirmsChange(expected,{...response,entry:{id:1}}));
  response.shelf.documents[1].current.note += '!';
  assert(!confirmsChange(expected,response));
});
