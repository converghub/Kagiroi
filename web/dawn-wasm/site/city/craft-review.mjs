// Read the canonical request independently of the compiler's postfix plan.
// Compare the entire Wasm module before granting access. No instruction from
// the proposal is executed by this reader.
import { stages } from './timing.mjs';

const expect=ok=>{ if (!ok) throw Error('依頼した式、生成した命令、読み取り範囲が一致しません。'); };
const number=/^(?:0|[1-9][0-9]{0,8})(?:\.[0-9]{1,6})?$/;
const label=/^[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ーA-Za-z][\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ーA-Za-z0-9]{0,11}$/u;
const equal=(a,b)=>expect(JSON.stringify(a)===JSON.stringify(b));

function expression(text) {
  const names=[],tokens=[];
  let pos=0;
  function atom() {
    if (text[pos]==='(') {
      pos++;
      sum();
      expect(text[pos++]===')');
      return;
    }
    const begin=pos;
    while (pos<text.length && !'()+-*/'.includes(text[pos])) pos++;
    const word=text.slice(begin,pos);
    if (number.test(word)) tokens.push(['value',Number(word)]);
    else {
      expect(label.test(word));
      if (!names.includes(word)) names.push(word);
      tokens.push(['field',names.indexOf(word)]);
    }
  }
  function product() {
    atom();
    while (text[pos]==='*'||text[pos]==='/') {
      const op=text[pos++];
      atom();
      tokens.push([op==='*'?0xa2:0xa3]);
    }
  }
  function sum() {
    product();
    while (text[pos]==='+'||text[pos]==='-') {
      const op=text[pos++];
      product();
      tokens.push([op==='+'?0xa0:0xa1]);
    }
  }
  sum();
  expect(pos===text.length && names.length>0 && names.length<=8 && tokens.length<=31);
  return {names,tokens};
}

export function reviewTool({plan,fingerprint}) {
  const text=plan.request;
  expect(typeof text==='string' && text.length<=144 && typeof fingerprint==='string' &&
    fingerprint.length<=4096 && /^(?:[0-9a-f]{2})+$/.test(fingerprint));
  const monitored=text.startsWith('更新の');
  const parts=(monitored?text.slice(3):text).split('=');
  expect(parts.length===2 && label.test(parts[0]) && plan.title===parts[0]);
  const alert=/が([0-9.]+)を超えたら教えて$/.exec(parts[1]);
  if (alert) expect(number.test(alert[1]));
  const limit=alert?Number(alert[1]):null;
  expect(limit===plan.limit);
  const {names,tokens}=expression(alert?parts[1].slice(0,alert.index):parts[1]);
  equal(names,plan.names);
  const scope=monitored?names.map(name=>{
    const entry=Object.entries(stages).find(([,title])=>title===name);
    expect(entry);
    return entry[0];
  }):[];
  equal(scope,plan.fields);

  const bytes=Uint8Array.from(fingerprint.match(/../g),x=>parseInt(x,16));
  let cursor=0;
  const take=(...values)=>{for (const n of values) expect(bytes[cursor++]===n);};
  function block(read) {
    const first=bytes[cursor++];
    let length=first;
    if (first>=128) {
      const next=bytes[cursor++];
      expect(next>0 && next<128);
      length=(first-128)+128*next;
    }
    const end=cursor+length;
    expect(end<=bytes.length);
    read();
    expect(cursor===end);
  }
  const value=n=>{
    take(0x44);
    expect(cursor+8<=bytes.length && Object.is(new DataView(bytes.buffer).getFloat64(cursor,true),n));
    cursor+=8;
  };
  const count=alert?2:1;
  function section(tag,read) {
    take(tag);
    block(()=>{take(count);read();});
  }
  take(0,97,115,109,1,0,0,0);
  section(1,()=>{
    for (let i=0;i<count;i++) {
      take(0x60,names.length);
      for (const _ of names) take(0x7c);
      take(1,i===0?0x7c:0x7f);
    }
  });
  section(3,()=>{take(0);if (alert) take(1);});
  section(7,()=>{
    take(6,114,101,115,117,108,116,0,0);
    if (alert) take(5,97,108,101,114,116,0,1);
  });
  section(10,()=>{
    for (let i=0;i<count;i++) block(()=>{
      take(0);
      for (const [opcode,operand] of tokens) {
        if (opcode==='value') value(operand);
        else if (opcode==='field') take(0x20,operand);
        else take(opcode);
      }
      if (i===1) { value(limit);take(0x64); }
      take(0x0b);
    });
  });
  expect(cursor===bytes.length);
}
