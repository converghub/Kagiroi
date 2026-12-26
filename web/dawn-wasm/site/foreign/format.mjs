// File names are display text. Only a loader can validate and run a file.
// Identification below selects the loader and explains unsupported machines.
export const limit = 32*1024*1024;
const arch = new Map([[3,'x86'],[62,'x86-64'],[40,'Arm'],[183,'AArch64'],[243,'RISC-V']]);
const windows = new Map([[0x14c,'x86'],[0x8664,'x86-64'],[0xaa64,'AArch64']]);
const stopped = (format,reason)=>({format,reason,route:null});
function require(ok) {
  if (!ok) throw Error('ファイルのヘッダーまたは長さが正しくありません。');
}

// Windows import names are case insensitive. ELF sonames are exact.
// File selection, the independent Worker and the Rust loader all enforce
// the same caps. No import name grants permission to open another file.
export function checkLibraries(route,mainBytes,files) {
  if (!Array.isArray(files) || files.length>32)
    throw Error('ライブラリは 32 ファイルまで追加できます。');
  if (!files.length) return;
  const windows=route==='win64';
  if (!windows && route!=='linux64') throw Error('追加できるのは x86-64 の実行ファイルだけです。');
  let total=mainBytes;
  const names=new Set();
  for (const {name,size,image} of files) {
    if (typeof name!=='string' || !/^[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,127}$/.test(name))
      throw Error('ライブラリ名は英数字で始まる 128 文字以内の半角英数字と _ . + - を使ってください。');
    const key=windows?name.toLowerCase():name;
    if (windows && !key.endsWith('.dll')) throw Error('Windows では DLL を選択してください。');
    if (names.has(key)) throw Error('同じ名前のファイルがあります（'+name+'）。');
    names.add(key);
    const n=image===undefined?size:image.byteLength;
    if (!Number.isSafeInteger(n) || n<64 || n>limit) throw Error('1 ファイルは 64 バイトから 32 MiB までです。');
    total+=n;
    if (total>2*limit) throw Error('実行ファイルとライブラリの合計は 64 MiB までです。');
  }
}

const encoder=new TextEncoder();
export function checkInputs(route,mainBytes,libraries,files) {
  if (!Array.isArray(files) || files.length>16)
    throw Error('入力ファイルは 16 個までです。');
  if (!files.length) return;
  if (!['linux64','win64'].includes(route)) throw Error('入力ファイルを指定できるのは x86-64 の ELF と EXE です。');
  const initial=mainBytes+libraries.reduce((sum,f)=>sum+(f.image?.length??f.size),0);
  const seen=new Set();
  let total=0;
  for (const {name,data,size} of files) {
    if (typeof name!=='string' || !name || name==='-' || name.startsWith('.') ||
        name.length>128 || /[\/\\:\x00-\x1f\x7f-\x9f\uD800-\uDFFF]/u.test(name) ||
        encoder.encode(name).length>128)
      throw Error('入力ファイル名は 128 バイト以内です。先頭のピリオドやパスの区切り文字は使えません。');
    if (seen.has(name)) throw Error('同名の入力ファイルが選ばれています。');
    seen.add(name);
    const len=data===undefined?size:data.byteLength;
    if (!Number.isSafeInteger(len) || len<0 || len>1024*1024)
      throw Error('入力ファイル 1 個の上限は 1 MiB です。');
    total+=len;
    if (total>4*1024*1024 || initial+total>2*limit)
      throw Error('入力は合計 4 MiB、実行ファイルとライブラリを含めて合計 64 MiB までです。');
  }
}

export function identify(bytes,{x64=false}={}) {
  require(bytes instanceof Uint8Array && bytes.length>=4 && bytes.length<=limit);
  const view=new DataView(bytes.buffer,bytes.byteOffset,bytes.byteLength);
  const half = p=>view.getUint16(p,true);
  const word = p=>view.getUint32(p,true);
  const quad = p=>Number(view.getBigUint64(p,true));
  const magic=word(0);
  if (magic===0x464c457f) {
    require(bytes.length>=52 && [1,2].includes(bytes[4]) && [1,2].includes(bytes[5]));
    const machine=view.getUint16(18,bytes[5]===1);
    const name=arch.get(machine)??'対象CPU '+machine;
    const format='ELF'+(bytes[4]===2?'64':'32')+'  ·  '+name;
    const amd64=x64 && machine===62;
    if ((!amd64 && machine!==183) || bytes[4]!==2 || bytes[5]!==1)
      return stopped(format,'この Linux 互換環境では AArch64 のリトルエンディアン版を使えます。');
    require(bytes.length>=64 && bytes[6]===1 && word(20)===1 && half(52)===64);
    if (![0,3].includes(bytes[7])) return stopped(format,'この ELF の OS ABI は未対応です。');
    if (![2,3].includes(half(16)) || !quad(24)) return stopped(format,'実行プログラムを選択してください。');
    const table=quad(32), count=half(56);
    require(table>=64 && half(54)===56 && count>0 && count<=512 && table<=bytes.length-count*56);
    let dynamic=false,load=false;
    for (let i=0;i<count;i++) {
      const p=table+i*56, type=word(p);
      if (type===3 || (amd64 && type===2)) dynamic=true;
      if (type===1 && (word(p+4)&1)) load=true;
      if (type===1 || type===3) require(quad(p+8)<=bytes.byteLength-quad(p+32));
    }
    require(load);
    return {route:amd64?'linux64':'elf',format,dynamic};
  }
  if (half(0)===0x5a4d) {
    require(bytes.length>=64);
    const p=word(60);
    require(p>=64 && p<=bytes.length-26 && word(p)===0x4550);
    const machine=half(p+4), kind=half(p+24), attributes=half(p+22);
    const format=(kind===0x20b?'PE32+':'PE32')+'  ·  '+(windows.get(machine)??'対象CPU '+machine);
    const amd64=x64 && machine===0x8664 && kind===0x20b;
    if (!amd64 && (machine!==0x14c || kind!==0x10b))
      return stopped(format,'現在の Win32 互換環境は x86 の PE32 に対応しています。');
    if (!(attributes&2) || attributes&0x2000)
      return stopped(format,'DLL ではなく起動用の EXE を選択してください。');
    const count=half(p+6),optional=half(p+20);
    require(count>0 && count<=96 && optional>=96 && p+24+optional+40*count<=bytes.length);
    if (amd64) {
      require(optional>=112);
      if (half(p+24+68)!==3) return stopped(format,'Windows のコンソール用 EXE を選択してください。');
    }
    return {route:amd64?'win64':'win32',format};
  }
  if (magic===0x3158454b) {
    require(bytes.length>=104 && word(12)===104 && [1,2].includes(half(6)));
    if (half(4)===1) return stopped('KEX v1','旧形式の KEX は検証できません。再構築した KEX v2 を選択してください。');
    require(half(4)===2);
    return {route:'inspect',format:'KEX v2  ·  '+({1:'x86-64',2:'AArch64'}[half(6)])};
  }
  if (magic===0x6d736100) return stopped('WebAssembly','C++ 工房で元のソースからビルドしてください。');
  return stopped('不明','この形式の実行環境はまだありません。');
}
