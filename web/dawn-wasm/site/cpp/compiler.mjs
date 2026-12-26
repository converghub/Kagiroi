import {digest} from './sdk.mjs';
import {execute,sources} from './wasi.mjs';

const encoder = new TextEncoder();
const decode = v=>new TextDecoder().decode(v);
const target = 'wasm32-wasip1';
const lib = '/lib/'+target;
const resource = '/lib/clang/22';

export async function compile({compiler,linker,sdk},source,level='1',progress=()=>{}) {
  if (!['0','1','2','3','z'].includes(level) || typeof source!=='string' ||
    !source.trim() || source.includes('\0') || encoder.encode(source).length>65536)
    throw Error('C++ ソースは 1〜65,536 バイトで入力してください。');
  const fs = sources(sdk,source);
  let diagnostics='';
  function run(tool,args) {
    const result = execute(tool,args,new Uint8Array(),fs);
    diagnostics += decode(result.err)+decode(result.out);
    if (result.status) throw Error(diagnostics||args[0]+' が終了しました ('+result.status+')');
  }
  progress('コンパイル中');
  run(compiler,['/bin/clang','--target='+target,'--sysroot=/','-resource-dir='+resource,
    '-std=c++20','-nostdinc++','-isystem','/include/c++/v1','-fwasm-exceptions',
    '-mllvm','-wasm-use-legacy-eh=false','-O'+level,'-Wall','-Wextra','-ferror-limit=6',
    '-c','/work/main.cpp','-o','/work/main.o']);
  progress('リンク中');
  run(linker,['wasm-ld','-L'+lib,lib+'/crt1.o','/work/main.o','-lc++','-lc++abi','-lunwind',
    '-lc','-lm',resource+'/lib/wasm32-unknown-wasip1/libclang_rt.builtins.a',
    '--strip-all','-z','stack-size=1048576','--max-memory=67108864','-o','/work/main.wasm']);
  const image = fs.product('main.wasm');
  const module = await WebAssembly.compile(image);
  return {image,module,diagnostics,level,source:await digest(encoder.encode(source)),id:await digest(image)};
}

export function evaluate(program,input) {
  const bytes = encoder.encode(input);
  if (bytes.length>65536) throw Error('入力は 64 KiB までです。');
  const start = performance.now();
  const {out,err,status} = execute(program.module,['dawn'],bytes);
  return {status,out,err,elapsed:performance.now()-start};
}
