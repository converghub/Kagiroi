// Payloads stay outside the frozen CPIO. LinuxCompat resolves names, symlinks,
// grants and ELF headers exactly as on a full mount.
import { checked, parts } from './rootfs.mjs';
const format = /^sha256-[A-Za-z0-9+/]{43}=$/;
const limit = 48 * 1024 * 1024;

async function verify(bytes, record) {
  if (bytes.length !== record.size) throw Error('rootfs のサイズが一致しません。');
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256',bytes));
  if ('sha256-'+btoa(String.fromCharCode(...digest)) !== record.integrity)
    throw Error('rootfs のダイジェストが一致しません。');
}

async function unpack(root,path,record) {
  if (!format.test(record?.integrity)) throw Error('rootfs integrity');
  const response=await fetch(new URL(path,root),{
    integrity:record.integrity,cache:'force-cache',redirect:'error'
  });
  if(!response.ok) throw Error('rootfs の索引を読み込めません。');
  return new Response(response.body.pipeThrough(new DecompressionStream('gzip')));
}

// `files`: what `parts` gives. An offset counts through all of them.
export function reader(entries, seedBytes, files, io) {
  const archiveBytes = files.reduce((sum, { size }) => sum + size, 0);
  const records = new Map(), cache = new Map();
  let total=0, last=-1, previousEnd=0;
  for (const [key,offset,length,integrity] of entries) {
    if (![key,offset,length].every(Number.isSafeInteger) || key<0 || key<=last || key>offset ||
        key+64>seedBytes || length<=64 || offset<previousEnd || offset+length>archiveBytes ||
        !format.test(integrity)) throw Error('不正な rootfs 索引です。');
    last=key; previousEnd=offset+length;
    let start=0, file=0;
    while(offset>=start+files[file].size) start+=files[file++].size;
    const {name,size}=files[file];
    if(previousEnd>start+size) throw Error('不正な rootfs 索引です。');
    records.set(key,{name,size,offset:offset-start,length,integrity});
  }
  return {
    get(key,localSize) {
      const record=records.get(key);
      if (!record || !localSize) return null;
      if (localSize!==64) throw Error('rootfs のファイル位置が一致しません。');
      let large;
      return {size:record.length,bytes:()=>{
        if (large) return large;
        if(cache.has(key)){
          const hit=cache.get(key);
          cache.delete(key);cache.set(key,hit);
          return hit;
        }
        const buffer=new SharedArrayBuffer(4+record.length);
        const status=new Int32Array(buffer,0,1);
        io.postMessage({...record,buffer});
        Atomics.wait(status,0,0,50000);
        if(Atomics.load(status,0)!==1) throw Error('rootfs のファイルを検証できません。');
        const bytes=new Uint8Array(buffer,4).slice();
        // A file larger than the cache is retained by the open descriptor only.
        if(bytes.length<=limit){
          while(total+bytes.length>limit){
            const oldest=cache.keys().next().value;
            total-=cache.get(oldest).length;cache.delete(oldest);
          }
          cache.set(key,bytes);total+=bytes.length;
        } else large=bytes;
        return bytes;
      }};
    }
  };
}

export async function prepare(root, config) {
  const url=new URL('rootfs.cpio',root);
  const [index, probe]=await Promise.all([
    unpack(root,'rootfs.index.gz',config.demand).then(r=>r.json()),
    fetch(url,{headers:{Range:'bytes=0-109'},cache:'no-store',redirect:'error'})
  ]);
  if (probe.status===200) {
    // Plain static servers may ignore Range. Authenticate the complete image.
    const image=await probe.arrayBuffer();
    await verify(new Uint8Array(image),config.archive);
    const before=parts(config).slice(0,-1).map(part=>checked(new URL(part.name,root),part).then(r=>r.arrayBuffer()));
    return {bytes:new Uint8Array(await new Blob([...await Promise.all(before),image]).arrayBuffer())};
  }
  if (probe.status!==206 || probe.headers.get('Content-Range')!=='bytes 0-109/'+config.archive.size ||
      index.version!==1 || !Array.isArray(index.entries)) throw Error('rootfs の配信形式が不正です。');
  await verify(new Uint8Array(await probe.arrayBuffer()),index.probe);
  const payload=unpack(root,'rootfs.seed.gz',index.packed);
  // The first blocking syscall cannot initialize a nested worker: its
  // startup itself needs an event turn on the Linux worker.
  const io = new Worker(new URL('./read-range.mjs', import.meta.url), {type:'module'});
  const ready = new Promise((resolve,reject)=>{
    const timer=setTimeout(()=>reject(Error('rootfs I/O timeout')),12000);
    io.onmessage=({data})=>{clearTimeout(timer);data==='ready'?resolve():reject(Error('rootfs I/O'));};
    io.onerror=()=>{clearTimeout(timer);reject(Error('rootfs I/O worker'));};
  });
  const [seed]=await Promise.all([payload.then(r=>r.arrayBuffer()),ready]);
  const bytes=new Uint8Array(seed);
  await verify(bytes,index.seed);
  return {bytes,files:reader(index.entries,bytes.length,parts(config),io)};
}
