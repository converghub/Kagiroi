import test from 'node:test';
import assert from 'node:assert/strict';
import { eventName, maxHistoryBytes, parseHistory } from '../site/city/history.mjs';
import { mountHistory } from '../site/city/history-view.mjs';

const row=(n=1)=>({number:String(n),parent:n===1?0:String(n-1),at:107,
  groups:[[1,1,110],[2,2,32],[3,1,5],[4001,6,0]],active:[4001],
  root:n.toString(16).padStart(64,'0'),ram:'f'.repeat(64)});
const history=()=>({
  schema:'kagiroi.city.history.v1',role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
  name:'records/wing-2',rows:[row(),row(2)],returns:[
    {number:'1',key:row().root,tasks:[],ns:1858274333,worker:true,attached:true},
    {number:'2',key:row(2).root,tasks:[4001],ns:750000},
    {number:'2',key:row(2).root,tasks:[],ns:0,worker:true},
    {number:'2',key:row(2).root,tasks:[],ns:6187412917}
  ]});
const bytes=data=>new TextEncoder().encode(typeof data==='string'?data:JSON.stringify(data));
const parse=data=>parseHistory(bytes(data));

test('a history is shown only when every field is known, bounded and consistent',()=>{
  const value=parse(JSON.stringify(history(),null,2));
  const events=value.rows.flatMap(r=>r.events);
  assert.deepEqual(events.map(e=>e.kind),['attached','task','worker','vm']);
  assert.deepEqual(events.map(eventName),['監督者の再接続','PID 4001 復旧','監督者交代','QEMU 復旧']);
  assert.doesNotMatch(JSON.stringify(value),/"(key|ram|root|screen)"/);
  const invalid=[
    d=>d.schema+='x',d=>d.name='https://host/a',d=>d.name='../x',d=>d.name='a/'+'b'.repeat(256),
    d=>d.release_proof=true,d=>d.acceptance_eligible=0,d=>d.role='production',
    d=>d.screen='pixels',d=>d.rows[0].screen='pixels',d=>d.rows[0].command='shell',d=>d.returns[0].url='example',
    d=>d.rows=[],d=>d.rows=Array.from({length:17},(_,i)=>row(i+1)),d=>d.rows[0]=null,
    d=>d.rows[0].number=1,d=>d.rows[0].number='01',d=>d.rows[1].number='3',
    d=>d.rows[1].number='18446744073709551616',d=>d.rows[1].parent=1,
    d=>d.rows[1].parent='2',d=>d.rows[0].parent='0',
    d=>d.rows[0].root=d.rows[1].root,d=>d.rows[0].ram='f'.repeat(65),d=>d.rows[0].at='107',
    d=>d.rows[0].groups=[],d=>d.rows[0].groups.push([4001,1,0]),d=>d.rows[0].groups.reverse(),
    d=>d.rows[0].groups[1][1]=254,d=>d.rows[0].groups[0][1]=0,d=>d.rows[0].groups[0][0]=false,
    d=>d.rows[0].groups[0][2]=2**53,d=>d.rows[0].groups[0].push(1),
    d=>d.rows[0].active=[4001,4001],d=>d.rows[0].active=[1],d=>d.rows[0].active=[4294967296],
    d=>d.rows[0].active=[4002],d=>d.returns.push(...Array(29).fill(d.returns[0])),
    d=>d.returns[0].number='2',d=>d.returns[0].key=d.rows[1].root,d=>d.returns[0].ns=-1,
    d=>d.returns[0].ns=0.1,d=>d.returns[0].tasks=[4001],d=>d.returns[1].tasks=[4002],
    d=>d.returns[1].tasks=[4001,4001],d=>d.returns[1].worker=false,d=>d.returns[3].attached=true,
    d=>d.returns[0].attached=false,d=>delete d.returns[0].worker,d=>d.returns[0]=null
  ];
  for(const edit of invalid) {
    const data=history();
    edit(data);
    assert.throws(()=>parse(data),/復旧履歴/,String(edit));
  }
  const plain=JSON.stringify(history());
  for(const raw of [plain.replace('{','{"name":"private/text",'),plain.replace('{','{"__proto__":{},'),
    plain.replace('"at":107','"at":107.000000000000001'),plain.replace('"name"','"na\\u006de"'),
    '['.repeat(10000)+']'.repeat(10000),plain+'\n{}',' '.repeat(maxHistoryBytes)+plain])
    assert.throws(()=>parse(raw),/復旧履歴/);
  assert.throws(()=>parseHistory(new Uint8Array([0xff,0x61])),/復旧履歴/);
  assert.throws(()=>parseHistory(null),/復旧履歴/);
});

test('closing and superseding reads invalidate both a pending file and a pending camera',async t=>{
  class Element extends EventTarget {
    constructor() {
      super();
      this.hidden=true;
      this.attributes=new Map();
      this.offsetHeight=80;
      this.children=[];
      this.dataset={};
      this.value='';
      this.style={setProperty() {}};
    }
    replaceChildren(...nodes) {this.children=nodes;}
    append(...nodes) {this.children.push(...nodes);}
    getAttribute(key) {return this.attributes.get(key)??null;}
    setAttribute(key,value) {this.attributes.set(key,value);}
    removeAttribute(key) {this.attributes.delete(key);}
    click() {this.dispatchEvent(new Event('click'));}
    focus() {}
  }
  const dom=new Map();
  const get=id=>{
    if(!dom.has(id))dom.set(id,new Element());
    return dom.get(id);
  };
  const old=new Map(['document','ResizeObserver'].map(key=>[key,Object.getOwnPropertyDescriptor(globalThis,key)]));
  t.after(()=>{for(const [key,desc] of old) {
    if(desc)Object.defineProperty(globalThis,key,desc);
    else delete globalThis[key];
  }});
  globalThis.document={getElementById:id=>get(id.slice(5)),createElement:()=>new Element(),createElementNS:()=>new Element(),defaultView:new EventTarget()};
  get('map').ownerDocument=globalThis.document;
  globalThis.ResizeObserver=class {observe(){} disconnect(){}};
  const chosen=()=>get('history-event').children.findIndex(b=>b.getAttribute('aria-pressed')==='true');
  const deferred=()=>{
    let resolve;
    const promise=new Promise(done=>{resolve=done;});
    return {promise,resolve};
  };
  let prepare=valid=>valid();
  get('flight').setAttribute('aria-label','live');
  get('flight').setAttribute('aria-description','landmarks');
  const view=mountHistory({available:()=>true,prepare:valid=>prepare(valid),refresh(){},hideMenu(){}});
  const original=history();
  const file=new Blob([bytes(original)]);
  const stale=deferred();
  const pending=view.load({size:file.size,arrayBuffer:()=>stale.promise});
  await view.load(file);
  assert.equal(view.name,original.name);
  assert.equal(get('history-theater').disabled,false);
  assert.equal(view.presenting,false);
  assert.equal(get('history-time').value,'1');
  assert.equal(chosen(),2);
  assert.match(get('history-event').children[2].title,/QEMU.*6187412917 ns/);
  assert.match(get('history-title').textContent,/6\.19 秒/);
  get('history-prev').click();
  assert.equal(get('history-time').value,'0');
  assert.match(get('history-event').children[chosen()].title,/再接続/);
  view.layer.select(4001);
  assert.match(get('history-summary').textContent,/アプリ 4001.*6 タスク/);
  stale.resolve(bytes({...original,name:'old/file'}).buffer);
  await pending;
  assert.equal(view.name,original.name);
  assert.equal(get('history-time').value,'0');
  await view.load(new Blob([bytes({...original,screen:'must not appear'})]));
  assert.equal(view.layer,null);
  assert.equal(get('history-theater').disabled,true);
  assert.equal(get('history-stops').children.length,0);
  assert.equal(get('history-event').children.length,0);
  assert.equal(get('history-title').textContent,'復旧履歴');
  assert.equal(get('history-summary').textContent,'');
  assert.equal(get('history-notice').getAttribute('role'),'alert');
  assert.doesNotMatch(get('history-notice').textContent,/must not appear/);
  let read=false;
  await view.load({size:maxHistoryBytes+1,arrayBuffer(){read=true;}});
  assert.equal(read,false);
  const waiting=deferred(),camera=deferred();
  prepare=valid=>{waiting.resolve(valid);return camera.promise;};
  const loading=view.load(file);
  const valid=await waiting.promise;
  assert(valid());
  view.close();
  assert(!valid());
  camera.resolve(true);
  await loading;
  assert.equal(view.layer,null);
  assert.equal(view.name,undefined);
  assert.equal(get('history-panel').hidden,true);
  assert.equal(get('flight').getAttribute('aria-label'),'live');
  assert.equal(get('flight').getAttribute('aria-description'),'landmarks');
  prepare=valid=>valid();
  await view.load(file);
  assert.equal(view.name,original.name);
  globalThis.document.defaultView.dispatchEvent(new Event('pagehide'));
  assert.equal(get('history-theater').disabled,true);
  assert.equal(view.name,undefined);
  assert.equal(view.layer,null);
  assert.equal(get('history-panel').hidden,true);
  assert.equal(get('history-time').disabled,true);
  assert.equal(get('history-process').children.length,0);
  view.destroy();
  await view.load(file);
  assert.equal(view.layer,null);
});
