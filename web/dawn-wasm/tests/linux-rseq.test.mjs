import test from 'node:test';
import assert from 'node:assert/strict';
import {GuestError} from '../site/linux/machine.mjs';
import {registration,resumeSequence} from '../site/linux/rseq.mjs';

const ptr=64, descriptor=160, first=384, abort=488, signature=0xd428bc00;
function setup(pc=first) {
  const bytes=new Uint8Array(512), view=new DataView(bytes.buffer);
  const task={mem:{
    cpu:{
      reg(n) { assert.equal(n,32); return BigInt(pc); },
      host_pointer(addr,right) { return Number(right===4 && Number(addr)===abort); },
      restart_sequence(addr) { pc=Number(addr); }
    },
    read(at,n) {
      if (at<0 || at+n>bytes.length) throw new GuestError(14);
      return bytes.subarray(at,at+n);
    },
    write(at,data) {
      if (at<0 || at+data.length>bytes.length) throw new GuestError(14);
      bytes.set(data,at);
    }
  }};
  const word=(at,value)=>view.setBigUint64(at,BigInt(value),true);
  word(ptr+8,descriptor);
  word(descriptor+8,first);
  word(descriptor+16,24);
  word(descriptor+24,abort);
  view.setUint32(abort-4,signature,true);
  const enter=(p=ptr,len=32,flags=0,sig=signature)=>registration(task,p,len,flags,sig);
  return {task,bytes,view,word,enter,cs:()=>view.getBigUint64(ptr+8,true),pc:()=>pc};
}
test('preemption redirects once before commit, and never through an invalid descriptor',()=>{
  for (const pc of [first-4,first,first+20,first+24]) {
    const state=setup(pc);
    state.enter();
    resumeSequence(state.task);
    assert.equal(state.pc(),pc>=first && pc<first+24 ? abort : pc);
    assert.equal(state.cs(),0n);
    resumeSequence(state.task);
  }
  for (const flag of [ptr+16,descriptor+4]) {
    const state=setup();
    state.enter();
    state.bytes[flag]=1;
    resumeSequence(state.task);
    assert.equal(state.pc(),first);
    assert.equal(state.cs(),BigInt(descriptor));
  }
  for (const change of [
    s=>s.word(ptr+8,1n<<63n),s=>s.word(descriptor+24,first+4),
    s=>s.bytes[descriptor]++,s=>s.bytes[abort-2]^=1,s=>s.word(descriptor+16,1n<<38n)
  ]) {
    const s=setup();
    s.enter();
    change(s);
    assert.throws(()=>resumeSequence(s.task),{errno:14});
    assert.equal(s.pc(),first);
  }
});
