// Small numeric language for personal Dawn tools. Wasm receives only
// f64 operands. There is no import, call, loop, memory or user bytecode.
import { stages } from './timing.mjs';

const operators = {
  '+': [1, 0xa0, (x,y)=>x+y], '-': [1, 0xa1, (x,y)=>x-y],
  '*': [2, 0xa2, (x,y)=>x*y], '/': [2, 0xa3, (x,y)=>x/y]
};
const metric = new Map(Object.entries(stages).map(([id,label]) => [label,id]));
const labelPattern = /^[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ーA-Za-z][\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ーA-Za-z0-9]{0,11}$/u;
const numberPattern = /^(?:0|[1-9]\d{0,8})(?:\.\d{1,6})?$/;
const syntax = '「幅と高さを掛けて面積を出して」や「合計 = 単価 × 個数 + 送料」のように依頼してください。';
export const suggestions = [
  '幅と高さを掛けて面積を出して',
  '税込額 = (単価 × 個数 + 送料) × 1.1',
  '更新の検証とコンパイルの合計が100ミリ秒を超えたら教えて',
  '更新の取得の割合 = 取得 / (取得 + 検証 + コンパイル) × 100'
];

function ensure(ok, message = syntax) { if (!ok) throw Error(message); }
const operator = token => typeof token === 'string' && Object.hasOwn(operators,token);
const validName = text => typeof text==='string' && labelPattern.test(text) &&
  !/(https?|送信|削除|ファイル|接続|ダウンロード|パスワード|アップロード|実行|読み込|書き込)/iu.test(text);

// The output is a canonical expression, never a saved transcript or a
// continuation supplied by a model. Re-parse this form on every restart.
export function parseTool(text) {
  ensure(typeof text === 'string' && text.length <= 144);
  let q = text.normalize('NFKC').trim().replace(/[\s、,]/g,'').replace(/[。.!?]$/,'')
    .replaceAll('×','*').replaceAll('÷','/').replaceAll('−','-')
    .replace(/^(?:(?:次から|今後|やっぱり)は?)?(?:訂正:)?/,'')
    .replace(/(?:という|の)?(?:計算)?(?:アプリ|道具|ツール|パネル)(?:を)?(?:作って|つくって|にして)?$/,'');
  const observed = /^更新(?:の|で)/.test(q);
  if (observed) q=q.slice(3);
  let limit = null;
  const alarm = q.match(/が(\d+(?:\.\d+)?)(?:ミリ秒|ms)?を(?:超え|越え)たら(?:教えて|知らせて|警告して)$/);
  if (alarm) {
    ensure(numberPattern.test(alarm[1]));
    limit = Number(alarm[1]);
    q = q.slice(0, -alarm[0].length);
  }
  let title = '結果', expr = q;
  if (q.includes('=')) {
    const pair = q.split('=');
    ensure(pair.length === 2);
    [title,expr] = pair;
  } else {
    const pair = q.match(/^(.+?)(?:と|に|から|を)(.+?)(?:を|で)(足し|たし|引い|ひい|掛け|かけ|割っ|わっ)て(.+?)(?:を)?(?:出して|求めて|表示して|計算して)$/);
    const aggregate = q.match(/^(.+?)の(合計|平均|積|差)(?:を(?:出して|求めて|表示して|教えて))?$/);
    if (pair) {
      const symbol = {足し:'+',たし:'+',引い:'-',ひい:'-',掛け:'*',かけ:'*',割っ:'/',わっ:'/'}[pair[3]];
      title = pair[4];
      expr = pair[1] + symbol + pair[2];
    } else if (aggregate) {
      const names = aggregate[1].split(/と|・/);
      ensure(names.length >= 2 && names.every(validName));
      title = aggregate[2];
      expr = names.join({合計:'+',平均:'+',積:'*',差:'-'}[title]);
      if (title === '平均') expr = '('+expr+')/'+names.length;
    } else ensure(observed && alarm);
  }
  ensure(validName(title));
  const tokens = expr.match(/[()+*/-]|[^()+*/-]+/g);
  ensure(tokens && tokens.length <= 61);
  const postfix = [], stack = [], names = [];
  let operand = true;
  for (const token of tokens) {
    if (operand) {
      if (token === '(') { stack.push(token); continue; }
      if (numberPattern.test(token)) postfix.push(Number(token));
      else {
        ensure(validName(token));
        if (observed) ensure(metric.has(token),'この道具で読めるのは更新の工程別の合計時間だけです。');
        if (!names.includes(token)) names.push(token);
        postfix.push(token);
      }
      operand = false;
    } else if (token === ')') {
      while (stack.length && stack.at(-1)!=='(') postfix.push(stack.pop());
      ensure(stack.pop()==='(');
    } else {
      ensure(operator(token));
      while (operator(stack.at(-1)) && operators[stack.at(-1)][0]>=operators[token][0]) postfix.push(stack.pop());
      stack.push(token);
      operand = true;
    }
  }
  ensure(!operand && !stack.includes('(') && names.length && names.length<=8);
  postfix.push(...stack.reverse());
  ensure(postfix.length<=31 && (limit!==null || postfix.some(operator)));
  const fields = observed ? names.map(name=>metric.get(name)) : [];
  const request = (observed?'更新の':'') + title+'='+expr+(limit===null?'':'が'+limit+'を超えたら教えて');
  ensure(request.length<=144);
  return { request, title, names, fields, postfix, limit };
}

// A local model may propose one canonical arithmetic expression. This
// channel can never ask to subscribe to OS counters or create an alert.
export function draftFormula(value) {
  ensure(typeof value==='string' && value.length<=146);
  const request=value.replace(/\r?\n$/,'');
  const plan=parseTool(request);
  ensure(request===plan.request && !plan.fields.length && plan.limit===null,
    '手入力だけで使える式を1行で貼り付けてください。');
  return request;
}

// Omit all free text, field values and custom names. Other cities can
// reconstruct the exact arithmetic with numbered inputs or known counters.
export function portableRequest(text) {
  const plan=parseTool(text);
  const stack=[];
  for (const token of plan.postfix) {
    if (operator(token)) {
      const b=stack.pop(), a=stack.pop();
      stack.push('('+a+token+b+')');
    } else if (typeof token==='number' || plan.fields.length) stack.push(String(token));
    else stack.push('入力'+(plan.names.indexOf(token)+1));
  }
  const request=(plan.fields.length?'更新の':'')+'結果='+stack[0]+
    (plan.limit===null?'':'が'+plan.limit+'を超えたら教えて');
  ensure(parseTool(request).request===request);
  return request;
}

function block(bytes) {
  const n=bytes.length;
  ensure(n<16384);
  return [...(n<128?[n]:[(n&127)|128,n>>7]),...bytes];
}
const segment = (tag,bytes) => [tag,...block(bytes)];
const literal = n => {
  const data=new Uint8Array(8);
  new DataView(data.buffer).setFloat64(0,n,true);
  return [0x44,...data];
};

function emit(plan) {
  const code = plan.postfix.flatMap(token => typeof token==='number' ? literal(token)
    : operator(token) ? [operators[token][1]] : [0x20,plan.names.indexOf(token)]);
  // One function returns the numeric result. An optional second function
  // compares it to the requested threshold without calling out to the host.
  const bodies=[[0,...code,0x0b]];
  if (plan.limit!==null) bodies.push([0,...code,...literal(plan.limit),0x64,0x0b]);
  const count=bodies.length;
  const ids=Array.from(bodies.keys());
  const names=['result','alert'];
  return Uint8Array.from([0,97,115,109,1,0,0,0,
    ...segment(1,[count,...ids.flatMap(i=>[0x60,plan.names.length,...plan.names.map(()=>0x7c),1,i?0x7f:0x7c])]),
    ...segment(3,[count,...ids]),
    ...segment(7,[count,...ids.flatMap(i=>[...block([...new TextEncoder().encode(names[i])]),0,i])]),
    ...segment(10,[count,...bodies.flatMap(block)])
  ]);
}

function reference(plan,values) {
  const stack=[];
  for (const item of plan.postfix) {
    if (operator(item)) {
      const y=stack.pop(), x=stack.pop();
      stack.push(operators[item][2](x,y));
    } else stack.push(typeof item==='number'?item:values[plan.names.indexOf(item)]);
  }
  ensure(stack.length===1);
  return stack[0];
}

export function compileTool(text, savedCode) {
  const plan=parseTool(text);
  const bytes=emit(plan);
  const fingerprint=Array.from(bytes,b=>b.toString(16).padStart(2,'0')).join('');
  if (savedCode!==undefined) ensure(savedCode===fingerprint,'保存した版が生成結果と一致しません。');
  const module=new WebAssembly.Module(bytes);
  ensure(WebAssembly.Module.imports(module).length===0);
  const api=new WebAssembly.Instance(module).exports;
  function inspect(values) {
    const n=api.result(...values);
    const alert=plan.limit!==null && Boolean(api.alert(...values));
    ensure(Object.is(n,reference(plan,values)) && alert===(plan.limit!==null && n>plan.limit),
      '生成した計算と検算結果が一致しません。');
    return {n,alert};
  }
  const probes=[()=>0,()=>1,i=>i+2,i=>-1.25-i,i=>(i+3)*73.5];
  const results=probes.map(probe=>inspect(plan.names.map((_,i)=>probe(i))));
  ensure(results.some(r=>Number.isFinite(r.n)),'計算結果が得られません。ゼロで割る式を確認してください。');
  return {plan, fingerprint, checks:probes.length, run(values) {
    ensure(Array.isArray(values) && values.length===plan.names.length &&
      values.every(n=>Number.isFinite(n) && Math.abs(n)<=1e12),'各欄に数値を入力してください。');
    const result=inspect(values);
    ensure(Number.isFinite(result.n),'ゼロで割る計算や範囲外の値は表示できません。');
    return result;
  }};
}
