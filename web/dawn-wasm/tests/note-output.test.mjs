import {test} from 'node:test';
import assert from 'node:assert/strict';
import {capture,changes} from '../site/note-output.mjs';

const sample={id:7,edit:49,text:'朝🌏abc夜',start:3,end:6};
test('an output is applied once, to the text it was captured from, within the note size',()=>{
  const t=capture(sample);
  for (const edit of [{id:8},{edit:51},{text:'新'}])
    assert.throws(()=>changes(t,{...sample,...edit},'next'),/変わりました/);
  for (const update of [{start:2},{start:2,end:2},{start:6,end:3},{end:8},{text:'\0'}])
    assert.throws(()=>capture({...sample,...update}));
  for (const data of ['','a\0','\ud800','\udc00']) assert.throws(()=>changes(t,sample,data));
  {
    const state={...sample,text:'あ'.repeat(2047)+'x',start:2047,end:2048};
    const t=capture(state);
    assert.equal(changes(t,state,'y').next,state.text+'\ny');
    assert.throws(()=>changes(t,state,'yz'),/6,144/);
    assert.equal(changes(t,state,'字',true).next.length,2048);
    assert.throws(()=>changes(t,state,'🌏',true),/6,144/);
    assert.throws(()=>changes(t,{...state,edit:50},'y'));
  }
});
