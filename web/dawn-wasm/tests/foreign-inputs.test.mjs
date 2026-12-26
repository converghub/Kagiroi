import {test} from 'node:test';
import assert from 'node:assert/strict';
import {checkInputs,limit} from '../site/foreign/format.mjs';
import {pngSize} from '../site/foreign/pictures.mjs';

test('an input is a bounded name independent of the library namespace',()=>{
  const mib=1024*1024;
  const data=(name,size=0)=>({name,size});
  for(const route of ['win64','linux64']) {
    const check=(files,bytes=100)=>checkInputs(route,bytes,[data('x.dll',640)],files);
    check([data('x.dll'),{name:'日誌 1.txt',data:new Uint8Array([0,255])}]);
    check([data('あ'.repeat(42)+'bc')]);
    for(const name of ['', '-', '.hide', '/a', 'c:a', 'a\\b','a\0b','a\nb','あ'.repeat(43),'\ud800'])
      assert.throws(()=>check([data(name)]));
    assert.throws(()=>check([data('a'),data('a')]));
    for(const size of [NaN,undefined,-1,Infinity,mib+1])
      assert.throws(()=>check([{name:'big',size}]));
    const sixteen=Array.from({length:16},(_,i)=>data('f'+i,i<4?mib:0));
    check(sixteen);
    assert.throws(()=>check([...sixteen,data('last')]));
    assert.throws(()=>check([data('first',1),...sixteen.slice(0,4)]));
    check([data('a',mib)],limit*2-mib-640);
    assert.throws(()=>check([data('a',mib)],limit*2-mib-639));
  }
  assert.throws(()=>checkInputs('win32',100,[],[data('a')]));
  assert.throws(()=>checkInputs('elf',100,[],[data('a')]));
});

test('only one bounded static PNG can enter the bitmap decoder',()=>{
  const source=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2ZkAAAAASUVORK5CYII=','base64');
  assert.deepEqual(pngSize(source),{width:1,height:1});
  for (let i=0;i<source.length;i++) assert.equal(pngSize(source.subarray(0,i)),null);
  for (const [offset,bits] of [[0,0],[8,6],[16,0],[20,1025],[33,0xffffffff],[37,0x6163544c],[37,0x49484452]]) {
    const bytes=Buffer.from(source);
    bytes.writeUInt32BE(bits,offset);
    assert.equal(pngSize(bytes),null);
  }
  assert.equal(pngSize(Buffer.concat([source,source])),null);
  assert.equal(pngSize(Buffer.from('<svg></svg>')),null);
  assert.equal(pngSize(null),null);
});
