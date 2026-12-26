// Only trusted, terminating local transitions belong here. No external calls
// in execute or validate. The journal covers the entire group and its FIFO.
import {continuityStore,recoveryGroup} from './continuity.mjs';
import {beginWasmBatch} from './wasm-replay.mjs';

function demand(ok) {
  if (!ok) throw Error('復旧対象の操作またはメッセージが不正です。');
}

export async function resumeServices(db,storeName,name,members) {
  const services = new Map();
  const inbox = 'pending';
  for (const member of members) {
    demand(member.id !== inbox && typeof member.execute === 'function' && Object.hasOwn(member,'initial'));
    services.set(member.id,{member,execute:member.execute});
  }
  demand(services.size > 0);
  function checkCall(call) {
    demand(call && Object.keys(call).length === 3 && services.has(call.to) &&
      typeof call.name === 'string' && call.name.length > 0 && Array.isArray(call.args));
  }
  const group = recoveryGroup(name,[...members,{
    id:inbox,version:'fifo-1',validate(queue) {
      demand(Array.isArray(queue));
      for (const call of queue) checkCall(call);
    },
  }]);
  const journal = continuityStore(db,storeName,group);
  let head = await journal.read();
  if (!head.states) {
    const initial = Object.fromEntries(members.map(m=>[m.id,m.initial]));
    head = await journal.commit(head,{...initial,[inbox]:[]});
  }

  // A batch of local calls and all the messages they produce commit together.
  // Callers choose when to deliver the next message. No implicit re-dispatch
  // of an external input after a missing receipt.
  let active = false;
  async function advance(calls,deliver) {
    demand(!active);
    active = true;
    try {
      const next = structuredClone(head.states);
      const queue = next[inbox];
      const batch = deliver ? [queue.shift()] : structuredClone(calls);
      demand(Array.isArray(batch) && batch.length > 0);
      const outputs = [];
      // A private instance only needs to stay live between the first and
      // last calls to the same participant. JS steps still run in order.
      const running = new Map(), last = new Map();
      for (let i = 0; i < batch.length; i++) {
        const id = batch[i]?.to;
        if (services.has(id)) last.set(id,i);
      }
      for (const [i,call] of batch.entries()) {
        checkCall(call);
        const {member,execute} = services.get(call.to);
        const more = last.get(call.to) > i;
        const wasm = running.get(call.to) ?? (more && beginWasmBatch(member,next[call.to]));
        if (wasm) {
          outputs.push(wasm.append(call.name,call.args));
          if (more) running.set(call.to,wasm);
          else {
            next[call.to] = wasm.finish();
            running.delete(call.to);
          }
          continue;
        }
        const step = execute(next[call.to],call.name,call.args);
        demand(step && Object.hasOwn(step,'state') && typeof step.then !== 'function');
        next[call.to] = step.state;
        outputs.push(structuredClone(step.output));
        if (step.messages !== undefined) {
          demand(Array.isArray(step.messages));
          for (const message of step.messages) {
            checkCall(message);
            queue.push(message);
          }
        }
      }
      demand(running.size === 0);
      head = await journal.commit(head,next);
      return {sequence:head.sequence,outputs};
    } finally {
      active = false;
    }
  }
  return Object.freeze({
    get sequence() { return head.sequence; },
    get pending() { return head.states[inbox].length; },
    dispatch:calls=>advance(calls,false),
    deliver:()=>advance(null,true),
  });
}
