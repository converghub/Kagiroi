// Read only the three compiler assets from an exact, locally supplied release.
// Never evaluate the release's JavaScript, start its server, or extract to disk.
export const distribution = Object.freeze({
  filename:'cpp-playground-v1.4.1.tar.gz',bytes:44493838,
  url:'https://github.com/simfeo/CppPlaygroundSelfHosted/releases/tag/v1.4.1',
  sha256:'3f7e45df7108fe053bca19c93a92f0c0356f12ebd7affd9aeebc481121ada8ac'
});
export async function digest(bytes) {
  const sum = await crypto.subtle.digest('SHA-256',bytes);
  return Array.from(new Uint8Array(sum),b=>b.toString(16).padStart(2,'0')).join('');
}

async function expand(bytes,length) {
  const output = new Uint8Array(length);
  const reader = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip')).getReader();
  let position = 0;
  for (;;) {
    const {done,value} = await reader.read();
    if (done) break;
    output.set(value,position);
    position += value.byteLength;
  }
  if (position !== length) throw Error('コンパイラの展開に失敗しました。');
  return output;
}

// This reader is specific to the authenticated release above, including its
// USTAR prefixes. The SDK tree is immutable and contains no links or devices.
function files(bytes) {
  const found = new Map();
  const decoder = new TextDecoder('utf-8',{fatal:true});
  const string = (from,len)=>decoder.decode(bytes.subarray(from,from+len)).split('\0',1)[0];
  for (let pos=0;pos<bytes.length && bytes[pos];) {
    const prefix = string(pos+345,155);
    const name = (prefix ? prefix+'/' : '')+string(pos,100);
    const size = parseInt(string(pos+124,12),8);
    const start = pos+512;
    if (!Number.isSafeInteger(size) || size<0 || start+size>bytes.length) throw Error('SDK の形式が異なります。');
    if (bytes[pos+156]===48 && !/(?:wasip1|v1)-threads\//.test(name)) found.set('/'+name,bytes.subarray(start,start+size));
    pos = start+Math.ceil(size/512)*512;
  }
  return found;
}

export async function checkKit(bytes) {
  if (bytes.byteLength!==distribution.bytes || await digest(bytes)!==distribution.sha256)
    throw Error('C++ 開発キットが一致しません。'+distribution.filename+' を選んでください。');
}

export async function loadKit(bytes,progress=()=>{}) {
  await checkKit(bytes);
  progress('展開中');
  const items = files(await expand(bytes,48609280));
  const unpack = (file,length)=>expand(items.get('/cpp-playground-v1.4.1/dist/vendor/'+file),length);
  const sdk = files(await unpack('sysroot.tar.gz',103014400));
  progress('Clang を準備中');
  const compiler = await WebAssembly.compile(await unpack('clang.wasm.gz',61460484));
  const linker = await WebAssembly.compile(await unpack('wasm-ld.wasm.gz',34756198));
  return {sdk,compiler,linker};
}
