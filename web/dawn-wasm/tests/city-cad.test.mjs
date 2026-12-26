import test from 'node:test';
import assert from 'node:assert/strict';
import { activateCad, cadExample, compileCad, nextCad, openCad, reviewCad } from '../site/city/cad-program.mjs';
import { compareDrawings, maxBytes, readGeometry } from '../site/city/cad-dxf.mjs';

const draw=(records=[],unit=0)=>[
  0,'SECTION',2,'HEADER',9,'$INSUNITS',70,unit,0,'ENDSEC',
  0,'SECTION',2,'ENTITIES',...records.flat(),0,'ENDSEC',0,'EOF','',
].join('\n');
const line=(start,end,layer='0',handle='3F')=>[0,'LINE',5,handle,8,layer,10,start[0],20,start[1],11,end[0],21,end[1]];
const circle=(radius,x=0,handle='A')=>[0,'CIRCLE',5,handle,8,'台座',10,x,20,0,40,radius];
const compare=(a,b,query=cadExample)=>compareDrawings(a,b,activateCad(compileCad(query)));
const counts=result=>[result.same.length,result.added.length,result.removed.length];

test('the independent reader rejects a change to any byte or binding before instantiation',()=>{
  const p=compileCad('DXFの円の追加のみ青で表示して');
  for(let i=0;i<p.code.length/2;i++) {
    const changed=Buffer.from(p.code,'hex');
    changed[i]^=1;
    assert.throws(()=>reviewCad({...p,code:changed.toString('hex')}));
  }
  for(const code of [null,p.code+'00',p.code.slice(0,-2),p.code.toUpperCase(),'00'.repeat(512)]) {
    assert.throws(()=>reviewCad({...p,code}));
  }
  const other=compileCad('DXFの円弧の追加のみ青で表示して');
  assert.throws(()=>reviewCad({plan:other.plan,code:p.code}));
  assert.throws(()=>reviewCad({...p,plan:{...p.plan,kinds:['円弧']}}));
  assert.throws(()=>reviewCad({...p,plan:{...p.plan,external:true}}));
});

test('reload, revision, rollback and revoke retain only canonical grants and approved programs',()=>{
  const a=compileCad(cadExample),b=compileCad('図面の円弧の変更点を緑で表示');
  const first=nextCad(null,a), second=nextCad(first,b), restored=nextCad(second,openCad(second).previous);
  assert(!first.includes(cadExample));
  assert.deepEqual(openCad(first),{revision:1,current:a,previous:null});
  assert.deepEqual(openCad(second),{revision:2,current:b,previous:a});
  assert.deepEqual(openCad(restored),{revision:3,current:a,previous:b});
  assert.equal(openCad(null).current,null);
  assert.throws(()=>nextCad(restored,a));
  for(const mutate of [
    s=>{s.revision=0;},s=>{s.previous=null;},s=>{s.current.request=cadExample;},
    s=>{s.current.code=a.code;},s=>{s.previous.code+='00';},s=>{s.current.scope='all';},
    s=>{s.previous.authorization_mode='implicit';},s=>{s.url='unknown';},s=>{s.current=s.previous;},
    s=>{s.current.private='not part of a CAD tool';},
  ]) {
    const state=JSON.parse(second);mutate(state);
    assert.throws(()=>openCad(JSON.stringify(state)));
  }
  assert.throws(()=>openCad(' '+second));
  assert.throws(()=>openCad(second+' '.repeat(2048)));
});

test('units, structure, counts and sizes fail closed before drawings are compared',()=>{
  const a=draw([line([0,0],[25.4,50.8])],4);
  for(const [u,k] of [[1,1],[5,2.54],[6,.0254]]) {
    const b=draw([line([0,0],[k,2*k])],u);
    assert.deepEqual(counts(compare(a,b)),[1,0,0]);
  }
  assert.deepEqual(counts(compare(a,draw([line([0,0],[25.40000001,50.8])],4))),[1,0,0]);
  assert.deepEqual(counts(compare(a,draw([line([0,0],[25.400001,50.8])],4))),[0,1,1]);
  assert.throws(()=>compare(a,draw()),/未設定/);
  assert.throws(()=>readGeometry(draw([],11)),/単位/);
  for(const text of [
    '', '0\nEOF\n', 'AutoCAD Binary DXF\0', draw()+draw(), draw().replace('ENDSEC','SECTION'),
    draw().replace('EOF',''), draw([[0,'LINE',10,4,20,3]]),draw([[0,'POLYLINE',70,1]]),
    draw([[0,'LWPOLYLINE',90,3,10,0,20,0,10,1,20,1]]),
    draw([[0,'LWPOLYLINE',90,2,10,0,10,1,20,0,20,1]]),
    draw([circle(0)]),draw([circle(-1)]),draw([circle('Infinity')]),draw([circle('0x10')]),
    draw([circle(3,'NaN')]),draw([circle(3,'1e4096')]),draw([[...circle(2),40,1]]),
    draw([[...circle(2),210,'invalid']]),draw([[0,'ARC',10,0,20,0,40,2,50,0,51,360]]),
    draw([[0,'LINE',8,'X'.repeat(4100)]]), 'x'.repeat(maxBytes+1),
  ]) assert.throws(()=>readGeometry(text));
  assert.throws(()=>readGeometry(draw(Array(20001).fill(circle(1)))),/2万/);
  assert.throws(()=>readGeometry('999\nx\n'.repeat(250001)),/25万/);
});
