// Wasm is a CPU, not a host bridge. Executable input is always guest data.
// All supported guest addresses fit exactly in a JS Number. Registers remain
// unsigned 64-bit values until the ABI defines a smaller type.
export const calls=0x7fff00000000, limit=65536;
export function check(ok,reason='プログラムの長さまたはメモリ配置が正しくありません。') {
  if (!ok) throw Error(reason);
}
export function number(value,max=Number.MAX_SAFE_INTEGER) {
  const n=Number(value);
  check(Number.isSafeInteger(n) && n>=0 && n<=max);
  return n;
}
// Direct mapping operations for the independent CPU conformance checks.
export class Cpu {
  constructor(module,fast) {
    check(!WebAssembly.Module.imports(module).length,'CPU に利用できない外部参照があります。');
    this.x=new WebAssembly.Instance(module).exports;
    this.buffer=this.x.transfer();
    if (fast) this.x.enable_cache();
  }
  reserve(base,size) {
    return size>0 && size<=128*1024*1024 && this.x.guest_map(BigInt(number(base)),number(size))===1;
  }
  map(base,size) {
    check(this.reserve(base,size),
      'プログラムを配置できません。領域の重複や 128 MiB の上限を確認してください。');
  }
  seal(base,size,perm) {
    check(perm===3 || ([0,1,5].includes(perm) && this.x.seal(BigInt(number(base)),number(size,128*1024*1024),perm)),
      '書き換え可能なコードは実行できません。');
  }
  scratch(n) {
    return new Uint8Array(this.x.memory.buffer,this.buffer,n);
  }
  release(base,size) {
    return this.x.release_data(BigInt(number(base)),number(size,128*1024*1024))===1;
  }
  read(address,n) {
    number(n,limit);
    check(this.x.copy_out(BigInt(number(address)),n),'読み取り先が範囲外です。');
    return this.scratch(n).slice();
  }
  write(address,bytes) {
    number(address);
    for (let i=0;i<bytes.length;i+=limit) {
      const src=bytes.subarray(i,i+limit);
      this.scratch(src.length).set(src);
      check(this.x.copy_in(BigInt(address+i),src.length),'書き込み先が範囲外です。');
    }
  }
}
