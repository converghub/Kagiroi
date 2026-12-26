import assert from 'node:assert/strict';
import test from 'node:test';
import { reader } from '../site/linux/demand.mjs';

const integrity='sha256-'+btoa(String.fromCharCode(...new Uint8Array(32)));
// Two files read as one: `first` lies in the one, `second` in the other.
const first=[128,128,8192,integrity];
const second=[400,8700,4200,integrity];
const files=[{name:'commands.cpio',size:8400},{name:'rootfs.cpio',size:4500}];
const make=(entries,io)=>reader(entries,512,files,io);

test('reject invalid seed locations, overlapping bodies and missing digests',()=>{
  for(const bad of [[128,8700,4200,integrity],[490,8700,4199,integrity],[400,8000,4500,integrity],
    [400,8700,4201,integrity],[400,8350,4200,integrity],[400,8700,4200,''],[400,8700,0,integrity]]) {
    assert.throws(()=>make([first,bad]),/索引/);
  }
});
test('a verified body is cached by offset and a failed read never is',()=>{
  let reads=0;
  const files=make([first,second],{postMessage(msg){
    reads++;
    assert.deepEqual([msg.name,msg.offset,msg.size],['rootfs.cpio',300,4500]);
    new Uint8Array(msg.buffer,4).fill(72);
    Atomics.store(new Int32Array(msg.buffer,0,1),0,1);
  }});
  assert.equal(files.get(352,123),null);
  assert.equal(files.get(400,0),null);
  assert.throws(()=>files.get(400,65),/位置/);
  const f=files.get(400,64);
  assert.equal(f.size,4200);
  assert.equal(reads,0);
  assert.equal(f.bytes().length,4200);
  assert.equal(files.get(400,64).bytes()[99],72);
  assert.equal(reads,1);
  {
    let reads=0;
    const files=make([first],{postMessage(msg){
      reads++;
      Atomics.store(new Int32Array(msg.buffer,0,1),0,-1);
    }});
    for(let attempt=0;attempt<2;attempt++)assert.throws(()=>files.get(128,64).bytes(),/検証/);
    assert.equal(reads,2);
  }
});
test('the I/O worker releases only a verified complete range',async t=>{
  const original = globalThis.fetch;
  const originalSelf = globalThis.self;
  t.after(()=>{
    globalThis.fetch=original;
    if (originalSelf === undefined) delete globalThis.self;
    else globalThis.self=originalSelf;
  });
  let ready;
  globalThis.self={postMessage(data){ready=data;}};
  await import('../site/linux/read-range.mjs');
  assert.equal(ready,'ready');
  const bytes = Uint8Array.from([0,5,9,8]);
  const hash = await crypto.subtle.digest('SHA-256', bytes);
  for (const [status,range,body,expected] of [
    [206,'bytes 10-13/20',bytes,1],
    [200,'bytes 10-13/20',bytes,-1],
    [206,'bytes 11-14/20',bytes,-1],
    [206,'bytes 10-13/20',bytes.slice(1),-1],
    [206,'bytes 10-13/20',bytes.slice().reverse(),-1],
  ]) {
    const buffer=new SharedArrayBuffer(8);
    globalThis.fetch=async (_url,options)=>{
      assert.equal(options.headers.Range,'bytes=10-13');
      assert.equal(options.redirect,'error');
      return new Response(body,{status,headers:{'Content-Range':range}});
    };
    await self.onmessage({data:{buffer,size:20,offset:10,length:4,
      integrity:'sha256-'+btoa(String.fromCharCode(...new Uint8Array(hash)))}});
    assert.equal(Atomics.load(new Int32Array(buffer,0,1),0),expected);
    assert.deepEqual([...new Uint8Array(buffer,4)],expected===1?[...bytes]:[0,0,0,0]);
  }
});
