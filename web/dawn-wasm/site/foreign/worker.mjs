import {bundleConfig} from '../assets.mjs';
import {digest} from '../cpp/sdk.mjs';
import {checkInputs,checkLibraries,identify} from './format.mjs';

const root=new URL('../',import.meta.url);
const progress=text=>self.postMessage({text});
const decode=bytes=>new TextDecoder('utf-8',{ignoreBOM:true}).decode(bytes);

async function x64(config,image,input,mode,libraries,args,files,ctype) {
  const {x64:profile}=config;
  if (profile?.profile!=='x64-console-v1' || !/^sha256-[a-zA-Z0-9+/]{43}=$/.test(profile.integrity))
    throw Error('配布に x86-64 の命令実行環境がありません。');
  const [{checked},{prepare,execute,compare}]=await Promise.all([
    import('../linux/rootfs.mjs'),import('./x64/run.mjs')
  ]);
  const module=await WebAssembly.compileStreaming(checked(new URL('dawn_x64.wasm',root),profile));
  if (mode==='probe') {
    const x=prepare(module,image,false,'',libraries,args,files,ctype);
    const names=new Uint8Array(x.memory.buffer,x.app_bytes(5),x.app_length(5));
    return {ready:true,unavailable:names.length?decode(names).split('\n'):[]};
  }
  const result=mode==='compare' ? compare(module,image,input,(i,route)=>
    progress('比較 '+i+' / 12  ·  '+(route==='cached'?'命令を再利用':'逐次実行')),libraries,args,files,ctype) :
    execute(module,image,input,mode??'interpreter',libraries,args,files,ctype);
  return {...result,stdoutBytes:result.stdout,stdout:decode(result.stdout),stderr:decode(result.stderr)};
}

async function elf(config,image,input,format,mode) {
  if (!config.cpu) throw Error('この配布に Linux の命令変換器が含まれていません。');
  const [{checked,mount},{JitHost},{mountProgram,runELF},{interpreter,compareELF}]=await Promise.all([
    import('../linux/rootfs.mjs'),import(new URL('kwemu-jit.mjs',root)),
    import('./elf.mjs'),import('./paths.mjs')
  ]);
  const compile=(name,record)=>WebAssembly.compileStreaming(checked(new URL(name,root),record));
  const [module,service]=await Promise.all([compile('cpu.wasm',config.cpu),compile('linux.wasm',config.service)]);
  const backend={module,JitHost};
  let result;
  if (mode==='compare') {
    if (format.dynamic) throw Error('実行方式の比較は静的リンクの ELF で利用できます。');
    result=await compareELF(service,image,backend,input,(i,route)=>
      progress('比較 '+i+' / 12  ·  '+(route==='jit'?'命令変換':'逐次実行')));
  } else {
    const libraries=format.dynamic ? await mount(root,config,n=>progress('ライブラリを準備中  '+n+'%')) : null;
    progress('Linux 互換で実行中');
    result=await runELF(mode==='interpreter'?interpreter(backend):backend,
      mountProgram(service,image),input,libraries);
    result.mode=mode==='interpreter'?'interpreter':'jit';
  }
  return {...result,stdoutBytes:result.stdout,stdout:decode(result.stdout),stderr:decode(result.stderr)};
}
self.onmessage=async({data:{image,id,input,mode,libraries=[],args=[],files=[],ctype=null}})=>{
  self.onmessage=null;
  try {
    if (await digest(image)!==id) throw Error('選択したファイルと一致しません。');
    const config=await bundleConfig('linux.json');
    const format=identify(image,{x64:config.x64?.profile==='x64-console-v1'});
    checkLibraries(format.route,image.length,libraries);
    for (const file of libraries)
      if (!(file.image instanceof Uint8Array) || await digest(file.image)!==file.id)
        throw Error('選択したライブラリと一致しません。');
    if (!Array.isArray(args) || (args.length && !['linux64','win64'].includes(format.route)))
      throw Error('引数を指定できない形式です。');
    if (ctype!==null && (format.route!=='linux64' || !(ctype instanceof Uint8Array) || ctype.length!==353616))
      throw Error('GNU Linux の LC_CTYPE を選んでください。');
    checkInputs(format.route,image.length+(ctype?.length??0),libraries,files);
    for (const file of files)
      if (!(file.data instanceof Uint8Array) || await digest(file.data)!==file.id)
        throw Error('選択した入力ファイルと一致しません。');
    let result;
    if (format.route==='elf') result=await elf(config,image,input,format,mode);
    else if (format.route==='linux64' || format.route==='win64') result=await x64(config,image,input,mode,libraries,args,files,ctype);
    else if (format.route==='win32') {
      const {runWindows}=await import('./win32.mjs');
      progress('Win32 互換で実行中');
      result=await runWindows(root,config,image,input);
    } else throw Error(format.reason||'この形式は起動できません。');
    if (result.ready!==true) {
      const expected=result.raw?.stdout??result.stdoutBytes;
      const encoded=new TextEncoder().encode(result.stdout);
      result.textOutput=expected?.length===encoded.length &&
        encoded.every((value,i)=>expected[i]===value) && !result.stdout.includes('\0');
      if (!result.textOutput && expected instanceof Uint8Array && expected.length<=65536) {
        result.binary=expected.slice();
        result.stdout='';
      }
      delete result.raw;
      delete result.stdoutBytes;
    }
    self.postMessage({result});
  } catch (e) { self.postMessage({error:e.message||'互換アプリの実行を中断しました。'}); }
};
