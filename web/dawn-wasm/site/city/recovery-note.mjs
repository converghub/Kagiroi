// A .kgr is a private copy of the text. It is deliberately unrelated to
// the public letter format. Every complete line describes one frame; no
// fixed header, filename, registry entry or current report is required.
import { noteCircuit,proofChecks } from './morning-model.mjs';
import * as adopted from './recovery-adopted.mjs';
import { recoverFrames } from './letters-recovery.mjs';
import { encode } from './recovery-machine.mjs';

const {evidenceHash,whole,sha256String}=proofChecks;
const enc=new TextEncoder();
const maxBytes=6144*3;
export const maxRescueFile=192*1024;
const mask=i=>1<<i;
const fail='復元に必要な断片が足りないか、同じメモの内容を確認できません。';
function check(ok,why=fail){if(!ok) throw Error(why);}
const bytes=raw=>Uint8Array.from(raw.match(/../g),v=>parseInt(v,16));
const hex=b=>Array.from(b,x=>x.toString(16).padStart(2,'0')).join('');
const widthOf=n=>Math.ceil(n/64)*8;
function unpack(data,n) {
  const width=widthOf(n);
  const raw=hex(data).padEnd(16*width,'0');
  return Array.from({length:8},(_,i)=>BigInt('0x'+raw.slice(i*width*2,(i+1)*width*2)));
}

// Each column consists of complete 64-bit words. The straight-line
// program from the guest does every XOR on the entire column at once.
// Check every output against an independent sum before offering a file.
function interpret(plan,columns) {
  const slots=new Map(columns.map((v,i)=>[mask(i),v]));
  for(let i=0;i<plan.code.length;i+=2) {
    const a=plan.code[i], b=plan.code[i+1];
    check(slots.has(a) && slots.has(b) && !slots.has(a^b));
    slots.set(a^b,slots.get(a)^slots.get(b));
  }
  return plan.rows.map(row=>slots.get(row));
}

function encodeFrames(plan,columns,machine) {
  // Only a recipe compiled into this build can take the straight-line
  // path. Other editions use the bounded interpreter above.
  check(!machine || plan.depth===adopted.depth);
  const frames=machine ? encode(machine,columns) :
    plan.depth===adopted.depth?adopted.encodeColumns(columns):interpret(plan,columns);
  check(frames.length===plan.rows.length);
  return plan.rows.map((row,i)=>{
    const value=frames[i];
    check(value===columns.reduce((n,v,i)=>row&mask(i)?n^v:n,0n));
    return value;
  });
}

export async function protectNote(text,depth,machine) {
  check(typeof text==='string' && text.length>0 && text.length<=6144 && !text.includes('\r'),
    '変換を終えたメモ本文を用意してください。');
  const plan=noteCircuit(depth), data=enc.encode(text);
  check(new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(data)===text,'未確定の文字が含まれています。');
  const length=data.length, digest=await evidenceHash(data);
  const columns=unpack(data,length), frames=[...columns,...encodeFrames(plan,columns,machine)];
  const lines=await Promise.all(frames.map(async(value,i)=>{
    const raw=value.toString(16).padStart(widthOf(length)*2,'0');
    const base=['KGR1',depth,length,digest,i,raw].join('.');
    return base+'.'+await evidenceHash(base);
  }));
  const content=lines.join('\n')+'\n';
  check(content.length<=maxRescueFile);
  // Re-read the actual document with all eight original fragments absent.
  const restored=await recoverNote(lines.slice(8).join('\n'));
  check(restored.digest===digest && restored.text===text && restored.lostData===8);
  return Object.freeze({content,digest,length,count:frames.length,depth});
}

async function parseFrame(line) {
  const fields=line.split('.');
  if(fields.length!==7) return null;
  const [tag,rows,n,id,key,raw,hash]=fields;
  if(tag!=='KGR1' || !sha256String(id) || !sha256String(hash) ||
    !/^[0-9]{1,2}$/.test(rows) || !/^[0-9]{1,2}$/.test(key) || !/^[0-9]{1,5}$/.test(n) ||
    !/^[a-f0-9]+$/.test(raw)) return null;
  if(await evidenceHash(fields.slice(0,-1).join('.'))!==hash) return null;
  const depth=Number(rows), index=Number(key), length=Number(n);
  check(String(depth)===rows && String(length)===n && String(index)===key &&
    whole(depth,8,32) && whole(length,1,maxBytes) && whole(index,0,7+depth) &&
    raw.length===widthOf(length)*2);
  return {depth,length,id,index,value:BigInt('0x'+raw)};
}

export async function recoverNote(content) {
  check(typeof content==='string' && content.length>0 && content.length<=maxRescueFile);
  const lines=content.split(/\r?\n/);
  if(lines.at(-1)==='') lines.pop();
  check(lines.length<=80);
  const records=(await Promise.all(lines.map(parseFrame))).filter(Boolean);
  check(records.length>=8);
  const {depth,length,id:digest}=records[0];
  const plan=noteCircuit(depth);
  const frames=new Map();
  for(const r of records) {
    check(r.depth===depth && r.id===digest && r.length===length,
      '別のメモまたは異なる版の断片が混じっています。');
    check(!frames.has(r.index) || frames.get(r.index)===r.value);
    frames.set(r.index,r.value);
  }
  const kept=Array.from({length:8},(_,i)=>frames.get(i)??null);
  const rows=[],parity=[];
  plan.rows.forEach((v,i)=>{
    if(frames.has(8+i)){rows.push(v);parity.push(frames.get(8+i));}
  });
  const restored=recoverFrames(kept,rows,parity,widthOf(length));
  check(restored && restored.subarray(length).every(v=>v===0));
  const data=restored.subarray(0,length);
  check(await evidenceHash(data)===digest,'元の本文と照合できませんでした。');
  const text=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(data);
  check(text.length<=6144 && !text.includes('\r') && hex(enc.encode(text))===hex(data));
  const lostData=kept.filter(v=>v===null).length;
  const missing=Object.freeze(Array.from({length:8+depth},(_,i)=>i).filter(i=>!frames.has(i)));
  return Object.freeze({text,depth,digest,length,lostData,lostParity:depth-rows.length,
    present:frames.size,damaged:lines.length-records.length,missing});
}

export async function openRescue(file) {
  check(file?.size>0 && file.size<=maxRescueFile,'復元ファイルは192 KiBまでです。');
  const raw=await file.arrayBuffer();
  check(raw.byteLength===file.size);
  // Allow damage to individual lines, including bytes outside ASCII.
  return recoverNote(new TextDecoder('utf-8',{ignoreBOM:true}).decode(raw));
}

// The only public input is a count of equations. All remaining fields are
// regenerated from the grammar and a deterministic, non-personal challenge.
export async function circuitReceipt(depth) {
  const plan=noteCircuit(depth);
  const sample=Uint8Array.from({length:64},(_,i)=>(17+109*i)&255);
  const columns=unpack(sample,64),parity=encodeFrames(plan,columns);
  const expected=hex(sample);
  for(let lost=1;lost<256;lost++) {
    const kept=columns.map((v,i)=>lost&mask(i)?null:v);
    const actual=recoverFrames(kept,plan.rows,parity,8);
    check(actual && hex(actual)===expected);
  }
  const source=[hex(plan.rows),hex(plan.code)];
  const evidence=[255,plan.joint,plan.minimum,plan.direct,plan.code.length/2,
    await evidenceHash(bytes(parity.map(p=>p.toString(16).padStart(16,'0')).join('')))];
  return Object.freeze({source:Object.freeze(source),evidence:Object.freeze(evidence)});
}
