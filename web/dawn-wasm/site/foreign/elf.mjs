import {BootFiles} from '../linux/rootfs.mjs';
import {GuestError,utf8} from '../linux/machine.mjs';
import {LinuxJob} from '../linux/process.mjs';
import {identify} from './format.mjs';

export const executable='/dawn-program';
const pad=n=>Math.ceil(n/4)*4;
function record(name,data,mode) {
  const label=utf8.encode(name+'\0');
  const fields=[1,mode,0,0,1,0,data.length,0,0,0,0,label.length,0];
  const header='070701'+fields.map(n=>n.toString(16).padStart(8,'0')).join('');
  const offset=pad(header.length+label.length);
  const bytes=new Uint8Array(offset+pad(data.length));
  bytes.set(utf8.encode(header));
  bytes.set(label,header.length);
  bytes.set(data,offset);
  return bytes;
}

// Never place a user-supplied name, symlink, mode or second file in the
// archive. Keep the selected program separate from the system's boot image.
export function archive(image) {
  if (identify(image).route!=='elf') throw Error('Linux 用の ELF を選択してください。');
  const head=record(executable.slice(1),image,0o100555);
  const end=record('TRAILER!!!',new Uint8Array(),0);
  const bytes=new Uint8Array(512*Math.ceil((head.length+end.length)/512));
  bytes.set(head);
  bytes.set(end,head.length);
  return bytes;
}

export function mountProgram(service,image) {
  const bytes=archive(image);
  const bells=new Map();
  const {exports:api}=new WebAssembly.Instance(service,{dawn:{
    nonce:()=>crypto.getRandomValues(new BigUint64Array(1))[0]||1n,
    signal:id=>bells.get(id)?.()
  }});
  const p=api.reserve_archive(bytes.length);
  if (!p) throw Error('メモリを確保できません。');
  new Uint8Array(api.memory.buffer,p,bytes.length).set(bytes);
  if (!api.mount_archive()) throw Error('一時プログラムを読み込めません。');
  return new BootFiles(api,bells);
}

const denied=()=>{ throw new GuestError(13); };
const offline={socket:denied,open:denied,descriptor:denied};
const maximum=65536;

// The boot grant is never a substitute for the program grant. A released
// process must be unable to look up files or enumerate even a directory.
export function withLibraries(files,libraries,pid) {
  const check=owner=>files.get(owner,executable);
  return {
    api:files.api,bells:files.bells,
    stack:()=>files.stack(),
    get(owner,path,follow) {
      if (path===executable) return files.get(owner,path,follow);
      check(owner);
      return libraries.get(pid,path,follow);
    },
    entries(owner,path) {
      check(owner);
      return libraries.entries(pid,path);
    }
  };
}

export async function runELF(backend,files,stdin,libraries) {
  let used=0;
  const streams=[null,new Uint8Array(maximum),new Uint8Array(maximum)];
  const offsets=[0,0,0];
  const emit=(fd,part)=>{
    used+=part.byteLength;
    if (used>maximum) throw Error('出力が 64 KiB を超えました。');
    streams[fd].set(part,offsets[fd]);
    offsets[fd]+=part.byteLength;
  };
  if (utf8.encode(stdin).length>maximum) throw Error('入力は 64 KiB までです。');
  const pid=libraries?.api.shell_pid();
  if (libraries && !libraries.api.grant(0,pid)) throw Error('ライブラリを開けません。');
  try {
    const root=libraries?withLibraries(files,libraries,pid):files;
    const app=new LinuxJob(backend,root,emit,stdin,offline,offline,offline);
    const start=performance.now();
    const status=await app.run(executable,[executable]);
    return {status,stdout:streams[1].slice(0,offsets[1]),stderr:streams[2].slice(0,offsets[2]),
      instructions:app.instructions,compiled:app.compiled,failures:app.jitFailures,
      unsupported:[...app.unsupported].sort((a,b)=>a-b),elapsed:performance.now()-start};
  } finally {
    if (libraries) libraries.api.release(pid);
  }
}
