import {checkInputs,checkLibraries,identify} from '../format.mjs';
import {pathReport} from '../paths.mjs';
import {check,limit} from './machine.mjs';

const encoder=new TextEncoder();
function part(x,index) {
  return new Uint8Array(x.memory.buffer,x.app_bytes(index),x.app_length(index));
}
function error(x) {
  const reason=new TextDecoder().decode(part(x,0));
  const missing=/(?:^|: )missing (?:DLL|ELF library) ([A-Za-z0-9][A-Za-z0-9_.+-]{0,127})$/.exec(reason);
  if (missing) return Error('「'+missing[1]+'」が必要です。ファイルを追加してください。');
  switch (reason) {
    case 'invalid x86-64 entry instruction or branch':
      return Error('x86-64 のリトルエンディアン命令と分岐先を確認できません。');
    case 'expected a PE32+ console program':
      return Error('x86-64 用のコンソール版 EXE を選んでください。');
    case 'mapping overlap or memory limit (128 MiB)':
      return Error('領域の重複や 128 MiB の上限を確認してください。');
    case 'instruction limit (50 million)':
      return Error('命令数の上限（5000 万回）に達しました。');
    case 'ABI call limit (200000)':
      return Error('呼び出しが 20 万回を超えました。');
    case 'output exceeds 64 KiB':
      return Error('出力が 64 KiB を超えました。');
    default:
      return Error('このプログラムを実行できません。'+(reason?'（'+reason+'）':''));
  }
}

export function encodeArguments(args) {
  check(Array.isArray(args) && args.length<=31,'引数は 31 個までです。');
  const chunks=[];
  let size=0;
  for (const arg of args) {
    check(typeof arg==='string' && arg.length<4096 && !/[\0\uD800-\uDFFF]/u.test(arg),
      '引数には NUL を含まない UTF-8 の文字列を指定してください。上限は終端を含む 4096 バイトです。');
    const bytes=encoder.encode(arg);
    size+=bytes.length+1;
    check(size<=4096,'引数は終端を含む合計 4096 バイトまでです。');
    chunks.push(bytes);
  }
  const table=new Uint8Array(size);
  let pos=0;
  for (const bytes of chunks) {
    table.set(bytes,pos);
    pos+=bytes.length+1;
  }
  return table;
}

export function prepare(module,image,cached=false,input='',libraries=[],args=[],files=[],ctype=null) {
  const format=identify(image,{x64:true});
  check(['linux64','win64'].includes(format.route),format.reason);
  check(!WebAssembly.Module.imports(module).length,'CPU に利用できない外部参照があります。');
  checkLibraries(format.route,image.length,libraries);
  if (ctype!==null)
    check(format.route==='linux64' && ctype instanceof Uint8Array && ctype.length===353616,
      'GNU Linux の LC_CTYPE を選んでください。');
  const bytes=image.length+(ctype?.length??0);
  check(bytes+libraries.reduce((sum,lib)=>sum+lib.image.length,0)<=64*1024*1024,
    'LC_CTYPE を含む合計は 64 MiB までです。');
  checkInputs(format.route,bytes,libraries,files);
  const values=encodeArguments(args);
  const data=encoder.encode(input);
  check(data.length<=limit,'入力は 64 KiB までです。');
  const x=new WebAssembly.Instance(module).exports;
  const start=x.app_allocate(image.length,data.length);
  check(start>0);
  const memory=new Uint8Array(x.memory.buffer,start,image.length+data.length+16);
  memory.set(image);
  memory.set(data,image.length);
  crypto.getRandomValues(memory.subarray(-16));
  for (const file of libraries) {
    check(file.image instanceof Uint8Array,'選択したライブラリを読み込めません。');
    const name=encoder.encode(file.name);
    const place=x.app_library(name.length,file.image.length);
    if (!place) throw error(x);
    const dest=new Uint8Array(x.memory.buffer,place,name.length+file.image.length);
    dest.set(name);
    dest.set(file.image,name.length);
  }
  for (const file of files) {
    check(file.data instanceof Uint8Array,'選択した入力ファイルを読み込めません。');
    const name=encoder.encode(file.name);
    const place=x.app_file(name.length,file.data.length);
    if (!place) throw error(x);
    const dest=new Uint8Array(x.memory.buffer,place,name.length+file.data.length);
    dest.set(name);
    dest.set(file.data,name.length);
  }
  if (values.length) {
    const offset=x.app_arguments(values.length);
    if (!offset) throw error(x);
    new Uint8Array(x.memory.buffer,offset,values.length).set(values);
  }
  if (ctype!==null) {
    const place=x.app_ctype(ctype.length);
    if (!place) throw error(x);
    new Uint8Array(x.memory.buffer,place,ctype.length).set(ctype);
  }
  const kind=x.app_load(cached);
  if (!kind) throw error(x);
  check(kind===(format.route==='linux64'?1:2),'形式と実行方式が一致しません。');
  return x;
}

export function execute(module,image,input,mode='interpreter',libraries=[],args=[],files=[],ctype=null) {
  check(mode==='interpreter' || mode==='cached','実行方式が未対応です。');
  const start=performance.now();
  const x=prepare(module,image,mode==='cached',input,libraries,args,files,ctype);
  // Every run stops on exit, at a bounded entropy request, or on error.
  // Acquire fresh views after every call that could grow linear memory.
  for (;;) {
    const event=x.app_run();
    if (event===0) break;
    if (event!==1) throw error(x);
    crypto.getRandomValues(part(x,4));
  }
  const raw=part(x,3);
  check(raw.length<=128 && raw.length%4===0);
  const codes=new DataView(raw.buffer,raw.byteOffset,raw.length);
  const unsupported=Array.from({length:raw.length/4},(_,i)=>codes.getUint32(4*i,true));
  return {mode,status:x.app_status()>>>0,apiCalls:x.app_calls(),instructions:x.instructions(),
    cacheHits:x.cache_hits(),unsupported,failures:0,stdout:part(x,1).slice(),stderr:part(x,2).slice(),
    elapsed:performance.now()-start};
}

export function compare(module,image,input,progress=()=>{},libraries=[],args=[],files=[],ctype=null) {
  const samples=[];
  for (let i=0;i<12;i++) {
    const mode=((i%2)^((i>>1)%2))?'cached':'interpreter';
    progress(i+1,mode);
    samples.push(execute(module,image,input,mode,libraries,args,files,ctype));
  }
  const report=pathReport(samples,'cached');
  const selected=samples.find(row=>row.mode===(report.choice??'interpreter'));
  const timings=samples.map(({mode,elapsed,instructions,cacheHits,apiCalls})=>
    ({mode,elapsed,instructions,cacheHits,apiCalls}));
  return {...selected,report:{...report,timings}};
}
