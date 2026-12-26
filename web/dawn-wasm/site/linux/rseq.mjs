// Linux arm64 v1 rseq (32-byte records). One simulated CPU per Worker.
// No migration or guest signal delivery: the only interruption here is
// another register context running against the same address space.
import {GuestError} from './machine.mjs';

function invalid(errno=22) { throw new GuestError(errno); }

export function registration(task,ptr,len,flags,signature) {
  if (len!==32 || !Number.isSafeInteger(ptr) || ptr%32 || !ptr || flags!==0 && flags!==1) invalid();
  const old=task.rseq;
  if (old) {
    if (old.ptr!==ptr) invalid();
    if (old.signature!==signature) invalid(1);
    if (!flags) invalid(16);
  } else if (flags) invalid();
  const memory=task.mem;
  if (!memory.cpu.restart_sequence) invalid(38);
  const ids=new Uint8Array(8);
  if (flags) ids.fill(255,4);
  // Commit the registration only after writing CPU 0, or the unregistered
  // CPU id. The user owns the critical-section pointer and flags.
  memory.write(ptr,ids);
  task.rseq=flags?null:{ptr,signature};
  return 0;
}

function view(memory,ptr,size) {
  if (!Number.isSafeInteger(ptr)) invalid(14);
  const bytes=memory.read(ptr,size);
  return new DataView(bytes.buffer,bytes.byteOffset,size);
}

// Called only after the interrupted register image has been restored.
// Invalid metadata stops that guest. Never jump to an unchecked abort PC.
export function resumeSequence(task) {
  if (!task.rseq) return;
  const m=task.mem;
  const {ptr,signature}=task.rseq;
  const area=view(m,ptr,20);
  const cs=Number(area.getBigUint64(8,true));
  if (!cs) return;
  const record=view(m,cs,32);
  const flags=record.getUint32(4,true)|area.getUint32(16,true);
  const first=record.getBigUint64(8,true), last=first+record.getBigUint64(16,true);
  const abort=record.getBigUint64(24,true);
  const pc=m.cpu.reg(32);
  if (record.getUint32(0,true) || flags&~7 || last>=1n<<38n || abort>=1n<<38n ||
      abort<4n || abort%4n || abort>=first && abort<last ||
      !m.cpu.host_pointer(abort,4) || view(m,Number(abort)-4,4).getUint32(0,true)!==signature) invalid(14);
  const inside=pc>=first && pc<last;
  if (inside && flags&1) return;
  m.write(ptr+8,new Uint8Array(8));
  if (inside) m.cpu.restart_sequence(abort);
}
