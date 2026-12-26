// One durable cut for an entire group. The booting program supplies the
// members, their codecs and all permissions. A row cannot name code to run.
const utf8 = new TextEncoder();
const limit = 1024 * 1024;
const own = (o, key) => Object.hasOwn(o, key);
const requireValid = ok => { if (!ok) throw Error('復旧記録の内容または世代が一致しません。'); };
const label = v => typeof v === 'string' && /^[A-Za-z0-9_.-]{1,96}$/.test(v);

// Reject lossy JSON conversions (including sparse arrays and -0). A cut is
// a tree of values. Give shared objects stable ids and store them only once.
function checkTree(value, freeze, seen = new Set(), depth = 0) {
  requireValid(depth <= 64);
  if (value === null || typeof value === 'boolean' || typeof value === 'string') return;
  if (typeof value === 'number') return requireValid(Number.isFinite(value) && !Object.is(value,-0));
  requireValid(typeof value === 'object' && !seen.has(value));
  seen.add(value);
  const array = Array.isArray(value);
  const keys = Object.keys(value);
  requireValid(Object.getPrototypeOf(value) === (array ? Array.prototype : Object.prototype) &&
    Reflect.ownKeys(value).length === keys.length + Number(array) &&
    (!array || (keys.length === value.length && keys.every((k,i)=>k === String(i)))));
  for (const key of keys) {
    const field = Object.getOwnPropertyDescriptor(value,key);
    requireValid(own(field,'value') && key !== '__proto__');
    checkTree(field.value,freeze,seen,depth+1);
  }
  if (freeze) Object.freeze(value);
}

async function digest(body) {
  requireValid(typeof body === 'string' && body.length <= limit);
  const bytes = utf8.encode(body);
  requireValid(bytes.length <= limit);
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256',bytes));
  return Array.from(hash,b=>b.toString(16).padStart(2,'0')).join('');
}

export function recoveryGroup(name, members, verify = () => {}) {
  requireValid(label(name) && Array.isArray(members) && members.length > 0);
  const ids = new Map();
  for (const {id,version,validate} of members) {
    requireValid(label(id) && id !== '__proto__' && !ids.has(id) && typeof version === 'string' &&
      /^[A-Za-z0-9_.-]{1,160}$/.test(version) && typeof validate === 'function');
    ids.set(id,{version,validate});
  }
  const contract = JSON.stringify([1,name,Array.from(ids,([id,m])=>[id,m.version])]);
  function validateNow(result) {
    requireValid(result === true || result === undefined);
  }
  function inspect(sequence,states) {
    requireValid(Number.isSafeInteger(sequence) && sequence > 0);
    if (states === null) return; // Tombstone. Never go back to sequence 0.
    checkTree(states,true);
    requireValid(typeof states === 'object' && !Array.isArray(states) && Object.keys(states).length === ids.size);
    for (const [id,{validate}] of ids) {
      requireValid(own(states,id));
      validateNow(validate(states[id]));
    }
    validateNow(verify(states));
  }
  async function seal(sequence,states,source = null) {
    requireValid(source === null || label(source));
    // Inspect a private tree. No caller can mutate it across a digest await.
    // Validate the original shape before JSON can silently drop anything.
    checkTree(states,false);
    const copy = structuredClone(states);
    inspect(sequence,copy);
    const body = JSON.stringify([contract,sequence,copy,source]);
    return Object.freeze({body,sha256:await digest(body)});
  }
  async function open(row) {
    const {body,sha256} = row ?? {};
    requireValid(await digest(body) === sha256);
    const data = JSON.parse(body);
    requireValid(Array.isArray(data) && data.length === 4 && data[0] === contract && JSON.stringify(data) === body);
    const [,sequence,states,source] = data;
    requireValid(source === null || label(source));
    inspect(sequence,states);
    return Object.freeze({sequence,states,source});
  }
  return Object.freeze({key:'continuity.v1.'+name,seal,open});
}

// Read the group and dependent application records in the SAME transaction.
// No asynchronous digest, codec or transport work inside a live transaction.
function transact(db,storeName,keys,write,apply) {
  return new Promise((resolve,reject)=>{
    const tx = db.transaction(storeName,write ? 'readwrite' : 'readonly',
      write ? {durability:'strict'} : undefined);
    const store = tx.objectStore(storeName);
    let result, failure;
    tx.oncomplete = () => resolve(result);
    tx.onabort = () => reject(failure || tx.error || Error('復旧記録を確定できません。'));
    const exists = store.getKey(keys[0]);
    const reads = keys.map(key=>store.get(key));
    reads.at(-1).onsuccess = () => {
      try {
        requireValid(exists.result === undefined || reads[0].result !== undefined);
        result = apply(store,reads.map(r=>r.result));
        requireValid(typeof result?.then !== 'function');
      } catch (err) {
        failure = err;
        tx.abort();
      }
    };
  });
}

// A session owns its cursor. The application may update dependent records
// through the synchronous callback. Publish a result only after oncomplete.
export function continuityStore(db,storeName,group,source = null) {
  const cursors = new WeakMap();
  function remember(row,cut,related) {
    const head = Object.freeze({...cut,related,fingerprint:row?.sha256 ?? null});
    cursors.set(head,row);
    return head;
  }
  async function read(keys = []) {
    const [row,...values] = await transact(db,storeName,[group.key,...keys],false,(_,v)=>v);
    return remember(row,row === undefined ? {sequence:0,states:null} : await group.open(row),values);
  }
  async function commit(head,states,keys = [],apply = () => {}) {
    requireValid(cursors.has(head));
    const expected = cursors.get(head);
    const next = await group.seal(head.sequence+1,states,source);
    const cut = await group.open(next);
    const result = await transact(db,storeName,[group.key,...keys],true,(store,[row,...values])=>{
      if (expected === undefined ? row !== undefined :
          row?.body !== expected.body || row?.sha256 !== expected.sha256)
        throw Error('復旧記録が更新されています。開き直してください。');
      const result = apply(store,values);
      store.put(next,group.key);
      return result;
    });
    return remember(next,cut,result);
  }
  return Object.freeze({read,commit});
}
