// Immutable trials plus a small local selection. An abandoned preparation
// never changes the selected lineage. All code is rederived at next boot.
import {demand} from './code.mjs';
import {decide} from './evidence.mjs';
import {genetic,inherited} from './genetics.mjs';

const schema = 'kagiroi.dawn.compiler_journal.v2';
const stamp = value=>typeof value==='string' && /^[0-9a-f]{64}$/.test(value);
const states = ['selected','pending','rejected','returned','interrupted','failed'];
const kinds = ['start','withdraw','test'];
export const limit = 16;
// The same boot pair can ship with a different visitor verifier. V1
// records have no inventory digest, even when every trial was local.
// Leave them in their original slot and never guess their generation.
export function keyFor(id,build) {
  demand(stamp(id) && stamp(build));
  return 'kagiroi.dawn.compiler.v2.'+build+'.'+id;
}

export async function checksum(value) {
  const bytes = new TextEncoder().encode(JSON.stringify(value));
  const hash = await crypto.subtle.digest('SHA-256',bytes);
  return Array.from(new Uint8Array(hash),b=>b.toString(16).padStart(2,'0')).join('');
}

export const activeRows = s=>s.rows.filter(x=>x.state==='selected');
export const lastId = s=>activeRows(s).at(-1)?.evidence.winner ?? s.root;
export function skipped(s) {
  const ids = new Set();
  for (const row of s.rows) {
    for (const option of row.evidence.candidates) {
      if (row.state !== 'selected' || row.evidence.winner !== option.id) ids.add(option.id);
    }
  }
  return [...ids];
}

const positive=n=>Number.isSafeInteger(n) && n>0;
const timestamp=n=>positive(n) && n<253402268400000;
const duration=n=>Number.isFinite(n) && n>=0;
const fields=(v,names)=>Object.keys(v).sort().join(' ')===names.split(' ').sort().join(' ');
const boot=/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/;
const common='boot from to generation sequence pauseMs';
const span=(r,from,to)=>boot.test(r.boot) && r.from===from && r.to===to &&
  positive(r.sequence) && positive(r.generation) && duration(r.pauseMs);

function installed(r,from,to,spare) {
  demand(fields(r,common+' standby matched units launcher') && span(r,from,to) &&
    r.standby===spare && positive(r.units) && positive(r.launcher) &&
    positive(r.matched) && r.matched>=2 && r.matched<=r.sequence);
}

function retired(row,spare) {
  const {at,reason,receipt}=row.returned;
  const {base,winner}=row.evidence;
  demand(fields(row.returned,'at reason receipt') && timestamp(at));
  if (reason==='manual') installed(receipt,winner,base.id,spare);
  else if (reason==='automatic') {
    demand(fields(receipt,common+' reason part operation compareMs') && span(receipt,winner,base.id)
      && duration(receipt.compareMs) && ['kernel','supervisor'].includes(receipt.part)
      && /^[a-z][a-z_0-9]{0,63}$/.test(receipt.operation)
      && ['execution_failed','output_mismatch','state_mismatch','result_mismatch'].includes(receipt.reason));
  } else demand(['startup','interrupted'].includes(reason) && receipt===null);
}

// Reconstruct the stack at each attempt, including later returns. A row
// cannot extend a losing branch, reuse a retired program, skip an active
// ancestor or claim to be the current implementation on two branches.
export function* history(s) {
  const stack=[], tried=new Set(), excluded=new Set();
  const head=()=>stack.at(-1)?.evidence.winner ?? s.root;
  const seek=id=>{
    while (head()!==id) {
      const removed=stack.pop();
      demand(removed?.state==='returned');
      excluded.add(removed.evidence.winner);
    }
  };
  for (const [index,row] of s.rows.entries()) {
    const {evidence,state}=row;
    seek(evidence.base.id);
    const choice=decide(evidence);
    if (genetic(evidence.search?.method))
      demand(JSON.stringify(evidence.search.prior)===JSON.stringify(inherited(stack.at(-1)?.evidence)));
    const adopted=['selected','returned'].includes(state);
    demand(states.includes(state) && timestamp(row.at) && stamp(row.digest)
      && fields(row,'at digest evidence state'+(adopted?' receipt':'')+(state==='returned'?' returned':''))
      && (state==='rejected')===!choice && stack.length<limit);
    if (state==='pending') demand(index===s.rows.length-1 && s.pending?.kind==='test');
    if (adopted) {
      installed(row.receipt,head(),choice.id,head());
      if (state==='returned') retired(row,stack.at(-1)?.evidence.base.id ?? s.root);
      stack.push(row);
    }
    demand(Array.isArray(evidence.skipped) && evidence.skipped.every(id=>excluded.has(id)));
    yield {row,index,excluded:[...excluded]};
    for (const option of evidence.candidates) {
      demand(!tried.has(option.id) && option.id!==s.root);
      tried.add(option.id);
      if (!adopted || option.id!==choice.id) excluded.add(option.id);
    }
  }
  seek(lastId(s));
  demand(stack.every(row=>row.state==='selected'));
}

function freeze(o) {
  if (o && typeof o==='object' && !Object.isFrozen(o)) {
    for (const value of Object.values(o)) freeze(value);
    Object.freeze(o);
  }
  return o;
}

export function initial(id,build,rows=[]) {
  demand(stamp(id) && stamp(build));
  return {schema,build,root:id,rows,pending:null};
}
export async function validate(s,id,build) {
  demand(stamp(id) && stamp(build) && fields(s,'schema build root rows pending') &&
    s.schema===schema && s.build===build && s.root===id &&
    Array.isArray(s.rows) && s.rows.length<=64 && activeRows(s).length<=limit);
  const pending=s.pending;
  demand(pending===null || (fields(pending,'kind head') && kinds.includes(pending.kind) &&
    pending.head===lastId(s) && (pending.kind==='test' || activeRows(s).length>0)));
  if (pending?.kind==='test') demand(s.rows.at(-1)?.state==='pending');
  for (const {row} of history(s)) demand(row.digest===await checksum(row.evidence));
  return freeze(s);
}

// The caller holds the exclusive per-build and per-image Web Lock. Also compare the
// exact previous value to detect an external clear, a second writer or
// stale tab. Do not store text, live memory, IPC data or a module.
export async function openJournal(storage, id, build) {
  const key = keyFor(id,build);
  let raw = storage.getItem(key);
  demand(raw === null || (raw.length > 0 && raw.length <= 1024*1024));
  let value = await validate(raw===null ? initial(id,build) : JSON.parse(raw),id,build);
  demand(storage.getItem(key) === raw);
  const update = change => {
    const next = structuredClone(value);
    change(next);
    // Keep space for the rollback receipt even when the origin quota is
    // reached after a successful install. JSON permits trailing spaces.
    const encoded = JSON.stringify(next)+' '.repeat(768*activeRows(next).length);
    demand(encoded.length <= 1024*1024 && next.rows.length <= 64 &&
      activeRows(next).length <= limit && storage.getItem(key) === raw);
    storage.setItem(key,encoded);
    raw = encoded;
    value = freeze(next);
  };
  const end = (s,reason,receipt) => {
    const row = activeRows(s).at(-1);
    demand(row);
    row.state='returned';
    row.returned={at:Date.now(),reason,receipt};
  };
  if (value.pending) update(s=>{
    if (s.pending.kind === 'test') s.rows.at(-1).state='interrupted';
    if (s.pending.kind === 'start') end(s,'interrupted',null);
    // An interrupted manual return has not committed either.
    s.pending=null;
  });
  return {
    get snapshot(){return value;},
    prepare(kind,row) {
      demand(!value.pending && kinds.includes(kind));
      if (kind === 'test') {
        demand(row.evidence.base.id === lastId(value) && row.evidence.winner
          && activeRows(value).length < limit && !skipped(value).includes(row.evidence.winner));
      } else demand(!row && activeRows(value).length);
      update(s=>{
        s.pending={kind,head:lastId(s)};
        if (row) s.rows.push({...row,state:'pending'});
      });
    },
    record(row) {
      demand(!value.pending && row.evidence.base.id === lastId(value) && !row.evidence.winner);
      update(s=>s.rows.push({...row,state:'rejected'}));
    },
    finish(receipt) {
      update(s=>{
        const {kind} = s.pending;
        if (kind === 'test') Object.assign(s.rows.at(-1),{state:'selected',receipt});
        if (kind === 'withdraw') end(s,'manual',receipt);
        s.pending=null;
      });
    },
    fail() {
      if (value.pending) update(s=>{
        if (s.pending.kind === 'test') s.rows.at(-1).state='failed';
        if (s.pending.kind === 'start') end(s,'startup',null);
        s.pending=null;
      });
    },
    recover(receipt) {
      demand(!value.pending);
      update(s=>end(s,'automatic',receipt));
    }
  };
}
