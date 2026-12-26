import test from 'node:test';
import assert from 'node:assert/strict';
import {beginWasmBatch,wasmParticipant} from '../site/wasm-replay.mjs';
import {resumeServices} from '../site/service-group.mjs';

// No exported memory or global. The i64 accumulator is only observable via
// future calls. 'trap' changes it before trapping. 'float' returns an f32.
const header = [0,97,115,109,1,0,0,0];
const section = (id, bytes) => [id, bytes.length, ...bytes];
const names = ['add','set','trap','id32','float'];
const fixture = () => Uint8Array.of(...header,
  ...section(1,[4,96,1,126,1,126, 96,1,126,0, 96,1,127,1,127, 96,1,127,1,125]),
  ...section(3,[5,0,1,1,2,3]),
  ...section(6,[1,126,1,66,0,11]),
  ...section(7,[5,...names.flatMap((s,i)=>[s.length,...Buffer.from(s),0,i])]),
  ...section(10,[5,11,0,35,0,32,0,124,36,0,35,0,11, 6,0,32,0,36,0,11,
    7,0,32,0,36,0,0,11, 4,0,32,0,11, 5,0,32,0,190,11]));
const copy = value => JSON.parse(JSON.stringify(value));

// Every split must reproduce both future observations and the full history.
async function compare(bytes, id, calls) {
  const allowed = [...new Set(calls.map(([name]) => name))];
  const {instance} = await WebAssembly.instantiate(bytes);
  const expected = calls.map(([name, args]) => instance.exports[name](...args));
  let state = [];
  const cuts = [state];
  const original = await wasmParticipant(id, bytes, allowed);
  for (const [i, [name, args]] of calls.entries()) {
    const res = original.execute(state, name, args);
    assert.equal(res.output, expected[i]);
    state = res.state;
    cuts.push(copy(state));
  }
  for (const [cut, prior] of cuts.entries()) {
    const fresh = await wasmParticipant(id, bytes, [...allowed].reverse());
    fresh.validate(prior);
    let resumed = copy(prior);
    for (let i = cut; i < calls.length; i++) {
      const res = fresh.execute(resumed, ...calls[i]);
      assert.equal(res.output, expected[i]);
      resumed = res.state;
    }
    assert.deepEqual(resumed, state);
    if (cut < calls.length) {
      const batch = beginWasmBatch(fresh,prior);
      for (let i = cut; i < calls.length; i++)
        assert.equal(batch.append(...calls[i]),expected[i]);
      assert.deepEqual(batch.finish(),state);
      assert.throws(() => batch.finish());
      assert.throws(() => batch.append(...calls[cut]));
    }
  }
  return expected;
}

test('private globals, i64 boundaries and void calls survive a JSON round trip at every cut', async () => {
  const max = (1n << 63n) - 1n, min = -(1n << 63n);
  const outputs = await compare(fixture(), 'accumulator', [
    ['set',[max]], ['add',[1n]], ['id32',[-2147483648]], ['add',[min]], ['id32',[2147483647]],
  ]);
  assert.deepEqual(outputs, [undefined, min, -2147483648, 0n, 2147483647]);
});

test('different continuations and a trap never mutate the accepted prefix', async () => {
  const p = await wasmParticipant('a', fixture(), ['set','add','trap']);
  const {state} = p.execute(p.initial,'set',[41n]);
  const before = copy(state);
  assert.throws(() => p.execute(state,'trap',[0n]), WebAssembly.RuntimeError);
  const next = p.execute(state,'add',[1n]);
  assert.equal(next.output, 42n);
  assert.equal(p.execute(state,'add',[-1n]).output, 40n);
  next.state[1][1][0] = '0';
  assert.deepEqual(state, before);
  assert.throws(() => p.validate(next.state));
});

test('code, identity, allowlist, each returned value and the length of a history are checked before use',async ()=>{
  const source = fixture(), allowed = ['add'];
  const opening = wasmParticipant('a',source,allowed);
  source.fill(0);
  allowed.push('trap');
  const p = await opening;
  const {state} = p.execute([],'add',[11n]);
  assert.throws(() => p.execute(state,'trap',[0n]), /復元/);
  for (const q of [await wasmParticipant('b',fixture(),['add']),
    await wasmParticipant('a',Uint8Array.of(...fixture(),0,1,0),['add']),
    await wasmParticipant('a',fixture(),['add','set'])]) {
    assert.notEqual(p.version,q.version);
    assert.throws(() => q.validate(state));
  }
  for (const step of [['add',['11'],'12'], ['add',['011'],'11'], ['add',['-0'],'0'],
    ['add',[11],'11'], ['add',['11'],11], ['add',['11'],'11',null], ['set',['0'],null],
    ['unknown',[],null], ['add',Array(1),'11']]) {
    assert.throws(() => p.validate([p.version,step]));
  }
  assert.throws(() => p.validate([p.version]));
  assert.throws(() => p.validate({}));
  assert.throws(() => p.validate(Array(1026)));
  {
    const p = await wasmParticipant('a',fixture(),['set']);
    const {state} = p.execute([],'set',[4n]);
    const full = [p.version,...Array(1024).fill(state[1])];
    p.validate(full);
    assert.throws(() => p.execute(full,'set',[8n]));
    assert.throws(() => p.validate([...full,state[1]]));
  }
});

test('refuses host imports, invalid grants, implicit JS conversions and unsupported signatures', async () => {
  const imported = Uint8Array.of(...header, ...section(1,[1,96,0,0]),
    ...section(2,[1,0,1,102,0,0]), ...section(7,[1,1,102,0,0]));
  assert(WebAssembly.validate(imported));
  await assert.rejects(wasmParticipant('a',imported,['f']));
  for (const grants of [[],['bogus'],['add','add'],Array(129)])
    await assert.rejects(wasmParticipant('a',fixture(),grants));
  await assert.rejects(wasmParticipant('__proto__',fixture(),['add']));
  const p = await wasmParticipant('a',fixture(),names);
  let read = false;
  const accessor = Object.defineProperty([1], 0, {get() { read = true; return 1; }});
  assert.throws(() => p.execute([],'id32',accessor));
  assert.equal(read,false);
  for (const n of [NaN, -0, 1.5, 2147483648, -2147483649, 0n, '1', true, null, {}])
    assert.throws(() => p.execute([],'id32',[n]));
  for (const args of [[], [1n,2n], [1], [1n << 63n], [-(1n << 63n) - 1n]])
    assert.throws(() => p.execute([],'add',args));
  assert.throws(() => p.execute([],'float',[0]));
  assert.equal(p.execute([],'add',[1n]).output,1n);
  assert.throws(() => p.execute([],'add',[1]));
});

// Minimal asynchronous store for sequential service tests. The actual
// transaction and process-loss tests run in libos-continuity-browser.mjs.
function memoryStore() {
  const rows = new Map();
  return {transaction() {
    const writes = new Map();
    let aborted = false;
    const store = {
      getKey:key=>({result:rows.has(key) ? key : undefined}),
      get(key) {
        const request = {result:structuredClone(rows.get(key))};
        queueMicrotask(() => {
          request.onsuccess();
          if (aborted) return tx.onabort();
          for (const [k,v] of writes) rows.set(k,v);
          tx.oncomplete();
        });
        return request;
      },
      put:(value,key)=>writes.set(key,structuredClone(value)),
    };
    const tx = {objectStore:()=>store, abort() { aborted = true; }};
    return tx;
  }};
}

const call = (to,name,...args) => ({to,name,args});
test('interleaved batches keep JS wrappers, pending delivery and private Wasm histories separate', async () => {
  const db = memoryStore();
  const a = await wasmParticipant('a',fixture(),['add','trap','id32']);
  const b = await wasmParticipant('b',fixture(),['add']);
  const wrapper = {...b,id:'relay',initial:[],execute(state,name,args) {
    return {state,output:name,messages:[call('a','id32',...args)]};
  }};
  assert.equal(beginWasmBatch(wrapper,[]),undefined);
  const open = () => resumeServices(db,'state','pair',[a,b,wrapper]);
  const first = await open();
  const result = await first.dispatch([call('a','add',3n),call('b','add',20n),
    call('relay','send',13),call('a','add',5n),call('b','add',1n)]);
  assert.deepEqual(result,{sequence:2,outputs:[3n,20n,'send',8n,21n]});
  const batch = beginWasmBatch(a,[]);
  assert.throws(() => batch.append('trap',[90n]),WebAssembly.RuntimeError);
  assert.throws(() => batch.append('add',[1n]));
  assert.throws(() => batch.finish());
  await assert.rejects(first.dispatch([call('b','add',99n),call('relay','send',8),
    call('a','add',3n),call('a','trap',90n)]),WebAssembly.RuntimeError);
  assert.equal(first.sequence,2);
  assert.equal(first.pending,1);
  const retry = [call('a','add',1n),call('b','add',2n)];
  assert.deepEqual(await first.dispatch(retry),{sequence:3,outputs:[9n,23n]});
  const fresh = await open();
  assert.deepEqual(await fresh.deliver(),{sequence:4,outputs:[13]});
  assert.equal(fresh.pending,0);
  assert.deepEqual(await fresh.dispatch(retry),{sequence:5,outputs:[10n,25n]});
});
