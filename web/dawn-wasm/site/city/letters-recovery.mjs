// The S3 fragment repair language has eight source fragments and one XOR
// mask per instruction. Neither the ticket nor the probe contains JS code.
import { requireCard } from './letters-wire.mjs';

export const seed='KGS3UP1:seed';
const tag='KGS3FX1:';
const masks=Array.from({length:255},(_,i)=>i+1);
const encode=text=>new TextEncoder().encode(text);
const hex=bytes=>Array.from(bytes,x=>x.toString(16).padStart(2,'0')).join('');
const weight=m=>m.toString(2).replaceAll('0','').length;
const size=[0,...masks.map(weight)];
const ticket=program=>program.length ? tag+hex(program) : seed;
const fail='8分割の復元手順と検証結果が一致しません。';
const verify=ok=>requireCard(ok,fail);

export function instructions(value) {
  if (value===seed) return [];
  verify(typeof value==='string' && /^KGS3FX1:(?:[0-9a-f]{2}){1,8}$/.test(value));
  return value.slice(tag.length).match(/../g).map(x=>parseInt(x,16));
}

// Eliminate missing columns, treating a whole (big-endian) fragment as the
// right hand side. The generator uses only rank, never the probe bytes.
function pivots(program,missing,rhs) {
  const rows=new Map();
  for (let i=0;i<program.length;i++) {
    let bits=program[i]&missing, value=rhs?.[i] ?? 0n;
    while (bits) {
      const bit=bits&-bits;
      if (!rows.has(bit)) { rows.set(bit,{bits,value}); break; }
      const other=rows.get(bit);
      bits^=other.bits;
      value^=other.value;
    }
    if (!bits && value) return null;
  }
  return rows;
}

function choose(program) {
  const fails=masks.filter(m=>pivots(program,m).size<size[m]);
  requireCard(fails.length,'この復元手順は欠損255通りすべてに対応済みです。');
  const missing=fails.sort((a,b)=>size[a]-size[b] || a-b)[0];
  const peers=fails.filter(m=>size[m]===size[missing]);
  let best, count=0;
  for (const row of masks) {
    const next=[...program,row];
    if (pivots(next,missing).size!==size[missing]) continue;
    const score=peers.filter(m=>pivots(next,m).size===size[m]).length;
    if (score>count || (score===count && size[row]<size[best])) {
      best=row;
      count=score;
    }
  }
  return {missing,row:best};
}

// Independent oracle: an erasure is ambiguous iff it contains a nonzero
// vector orthogonal to all rows. This never calls the decoder or generator.
export function examine(program) {
  const nulls=masks.filter(v=>program.every(r=>!(size[v&r]%2)));
  let covered=0n;
  for (const m of masks) if (!nulls.some(v=>(v&m)===v)) covered|=1n<<BigInt(m);
  const missing=nulls.sort((a,b)=>size[a]-size[b] || a-b)[0];
  if (!missing) return {covered};
  const peers=nulls.filter(v=>size[v]===size[missing]);
  const score=r=>peers.reduce((n,v)=>n+size[r&v]%2,0);
  const row=masks.filter(r=>size[r&missing]%2)
    .sort((a,b)=>score(b)-score(a) || size[a]-size[b] || a-b)[0];
  return {covered,missing,row};
}

function equation(mask,frames) {
  let value=0n;
  for (let i=0;i<8;i++) if (mask&(1<<i)) value^=frames[i];
  return value;
}

function split(bytes) {
  verify(bytes instanceof Uint8Array && bytes.length>=8 && bytes.length<=65536);
  const width=Math.ceil(bytes.length/8);
  const padded=hex(bytes).padEnd(width*16,'0');
  const frames=Array.from({length:8},(_,i)=>BigInt('0x'+padded.slice(i*width*2,(i+1)*width*2)));
  return {frames,width,length:bytes.length};
}
function pack(values,width) {
  return values.map(v=>v.toString(16).padStart(width*2,'0')).join('');
}
function retain(frames,missing) {
  return frames.map((v,i)=>missing&(1<<i)?0n:v);
}
function restore(program,kept,parity,missing,{width,length}) {
  const rhs=program.map((mask,i)=>parity[i]^equation(mask,kept));
  const rows=pivots(program,missing,rhs);
  if (!rows) return 'invalid';
  if (rows.size<size[missing]) return null;
  const frames=[...kept];
  for (let i=7;i>=0;i--) {
    const pivot=rows.get(1<<i);
    if (pivot) frames[i]=pivot.value^equation(pivot.bits^(1<<i),frames);
  }
  const raw=pack(frames,width);
  return /[^0]/.test(raw.slice(length*2)) ? 'invalid' : raw.slice(0,length*2);
}

// KGLS3 uses the same eight-lane elimination, with additional equations
// for simultaneous loss of data and repair frames. A missing parity frame
// is omitted, never substituted with a zero-valued equation.
export function recoverFrames(kept,rows,parity,width) {
  verify(Number.isInteger(width) && width>=1 && width<=8192 && Array.isArray(kept) &&
    kept.length===8 && Array.isArray(rows) && Array.isArray(parity) &&
    rows.length===parity.length && rows.length<=32 &&
    rows.every(r=>Number.isInteger(r) && r>0 && r<=255));
  const fits=n=>typeof n==='bigint' && n>=0n && n>>BigInt(width*8)===0n;
  verify(kept.every(n=>n===null || fits(n)) && parity.every(fits));
  const missing=kept.reduce((mask,f,i)=>f===null?mask|(1<<i):mask,0);
  const output=restore(rows,kept.map(f=>f??0n),parity,missing,{width,length:width*8});
  verify(output!=='invalid');
  if(output===null) return null;
  return Uint8Array.from(output.match(/../g),x=>parseInt(x,16));
}

export function coverage(program,bytes) {
  const source=split(bytes);
  const parity=program.map(row=>equation(row,source.frames));
  const wanted=hex(bytes);
  let actual=0n;
  for (const m of masks) {
    const result=restore(program,retain(source.frames,m),parity,m,source);
    if (result===null) continue;
    verify(result===wanted);
    actual|=1n<<BigInt(m);
  }
  verify(actual===examine(program).covered);
  return actual;
}

// Keep custody of the partial request and of the only commit. A broken
// candidate must leave both the active decoder and the retained bytes intact.
function transfer(previous,bytes,missing) {
  const source=split(bytes);
  const kept=retain(source.frames,missing);
  const history=[];
  let active=previous, committed=false;
  return {
    get active(){return active;}, get committed(){return committed;}, history,
    retained:()=>pack(kept,source.width),
    attempt(program,corrupt=false) {
      verify(!committed && (ticket(active)===ticket(program) ||
        (program.length===active.length+1 && ticket(program.slice(0,-1))===ticket(active))));
      const old=active;
      active=program;
      const parity=program.map(row=>equation(row,source.frames));
      if (corrupt) parity[parity.length-1]^=1n<<BigInt(8*source.width-1);
      const output=restore(active,kept,parity,missing,source);
      committed=output===hex(bytes);
      if (!committed) active=old;
      history.push([ticket(program),committed?'verified':output===null?'insufficient':'invalid',ticket(active)]);
      return committed?output:null;
    }
  };
}

// Exercise the installed program again on the real signed file, whose
// signature did not exist while selecting or qualifying the instruction.
export function restoreFile(value,token,missing) {
  const program=instructions(value);
  verify(Number.isInteger(missing) && missing>=1 && missing<=255);
  const request=transfer(program,encode(token),missing);
  const output=request.attempt(program);
  verify(output && request.committed);
  return new TextDecoder('utf-8',{fatal:true}).decode(
    Uint8Array.from(output.match(/../g),pair=>parseInt(pair,16)));
}

export function generate(value) {
  const parent=instructions(value);
  const {missing,row}=choose(parent);
  const expected=examine(parent);
  verify(row===expected.row && missing===expected.missing);
  return ticket([...parent,row]);
}

// A signed challenge lets a reader reconstruct every public probe. Each
// local adoption draws a new challenge *after* its instruction was chosen.
export async function trial(build,value,challenge=hex(crypto.getRandomValues(new Uint8Array(16)))) {
  const program=instructions(value);
  verify(program.length && typeof challenge==='string' && /^[a-f0-9]{32}$/.test(challenge));
  for (let i=0;i<program.length;i++) verify(program[i]===examine(program.slice(0,i)).row);
  const parent=program.slice(0,-1);
  const {missing}=examine(parent);
  const data=(purpose,code)=>encode(['kagiroi.city.recovery.v1',build,purpose,challenge,ticket(code)].join('/'));
  const sample=data('probe',program);
  const before=coverage(parent,sample), after=coverage(program,sample);
  verify((after&before)===before && ((after^before)&(1n<<BigInt(missing))));
  const transaction=transfer(parent,data('successor',program),missing);
  const kept=transaction.retained();
  verify(!transaction.attempt(parent) && transaction.history[0][1]==='insufficient');
  verify(!transaction.attempt(program,true) && transaction.history[1][1]==='invalid' && transaction.active===parent);
  const restored=transfer(transaction.active,data('rollback',parent),parent.length?1:0);
  const fallback=restored.attempt(restored.active);
  verify(fallback && !transaction.committed && transaction.retained()===kept);
  const output=transaction.attempt(program);
  verify(output && transaction.active===program && transaction.committed);
  const trace=[ticket(parent),value,missing,kept,transaction.history,restored.history,fallback,output];
  const result=hex(new Uint8Array(await crypto.subtle.digest('SHA-256',encode(JSON.stringify(trace)))));
  const bitmap=n=>n.toString(16).padStart(64,'0');
  return Object.freeze({challenge,missing,before:bitmap(before),after:bitmap(after),result});
}
