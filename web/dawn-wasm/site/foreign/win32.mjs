import {identify} from './format.mjs';
import {digest} from '../cpp/sdk.mjs';

const maximum=65536;
const utf8=new TextEncoder();
const installed=new WeakSet();

// Only this job's three standard handles use fixed, finite byte streams.
// Keep Browser86's disk and asynchronous paths (including their refusals).
// A zero-byte read at EOF must not suspend the process for keyboard input.
function pipes(guest,source,checkBuffer,output) {
  let offset=0;
  const memory=guest.memory;
  for (const name of ['ReadFile','WriteFile']) {
    const read=name==='ReadFile';
    const api=guest.apis.lookup('kernel32.dll',name);
    const original=api.fn;
    api.fn=(handle,p,n,done,overlap)=>{
      if (overlap || (read ? handle!==10 : handle!==11 && handle!==12))
        return original(handle,p,n,done,overlap);
      if (!done) return guest.apis.fail(87);
      checkBuffer(memory,done,4);
      memory.w32(done,0);
      if (n>128*1024*1024) return guest.apis.fail(8);
      if (read) {
        checkBuffer(memory,p,n);
        const data=source.subarray(offset,offset+n);
        memory.write(p,data);
        offset+=data.length;
        memory.w32(done,data.length);
      } else {
        if (n>maximum) throw Error('出力が 64 KiB を超えました。');
        output(handle===12?'stderr':'stdout',memory.read(p,n));
        memory.w32(done,n);
      }
      return 1;
    };
  }
}

export async function runWindows(root,config,image,input='') {
  if (identify(image).route!=='win32') throw Error('x86 の Win32 EXE を選択してください。');
  if (config.win32?.profile!=='pe32-console-v1') throw Error('この配布には Win32 が含まれていません。');
  const source=utf8.encode(input);
  if (source.length>maximum) throw Error('入力は 64 KiB までです。');
  const [{GuestProcess},{installWindowsApis},{selectProcessCodePage},{checkBuffer},memory]=await Promise.all([
    import(new URL('win32/runtime/process.js',root)),
    import(new URL('win32/compat.js',root)),
    import(new URL('win32/code-page.js',root)),
    import(new URL('win32/runtime/files.js',root)),
    import(new URL('win32/runtime/memory.js',root))
  ]);
  globalThis.windowsPointerCookie=()=>crypto.getRandomValues(new Uint32Array(1))[0]||1;
  globalThis.volumeSerial=parseInt((await digest(image)).slice(0,8),16);
  if (!installed.has(installWindowsApis)) {
    installWindowsApis();
    installed.add(installWindowsApis);
  }
  const exePath='C:/App/program.exe';
  let issue=null;
  const start=performance.now();
  const buffers={stdout:new Uint8Array(maximum),stderr:new Uint8Array(maximum)};
  const used={stdout:0,stderr:0};
  function output(stream,data) {
    if (used.stdout+used.stderr+data.length>maximum) throw Error('出力が 64 KiB を超えました。');
    buffers[stream].set(data,used[stream]);
    used[stream]+=data.length;
  }
  const guest=new GuestProcess({
    entries:[{path:exePath,data:image}],exePath,memoryMiB:128,instructionLimit:30000000,
    emit(kind,data) {
      if (kind==='window' || kind==='dialog' || kind==='draw')
        throw Error('この Win32 環境ではコンソールアプリを選択してください。');
      if (kind==='fault') issue=data.message;
      if (kind==='stdout') output(data.stream==='stderr'?'stderr':'stdout',utf8.encode(data.text));
    }
  });
  selectProcessCodePage(guest,932);
  pipes(guest,source,checkBuffer,output);
  while (guest.status==='running' && !guest.waiting) guest.tick(8192,Infinity);
  if (guest.status!=='exited') throw Error(issue||'この Win32 の待機処理には対応していません。');
  const stdout=buffers.stdout.slice(0,used.stdout);
  const stderr=buffers.stderr.slice(0,used.stderr);
  // Decode once, after all writes. Both UTF-8 and CP932 can span two writes.
  function decode(bytes) {
    try { return new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(bytes); }
    catch { return memory.ansiDecode(bytes); }
  }
  return {status:guest.exitCode,stdout:decode(stdout),stderr:decode(stderr),raw:{stdout,stderr},
    instructions:guest.cpu.instructions,apiCalls:guest.apiCalls,elapsed:performance.now()-start};
}
