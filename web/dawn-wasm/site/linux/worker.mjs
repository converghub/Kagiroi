import { bundleConfig } from '../assets.mjs';
import { checked, mount } from './rootfs.mjs';
import { DatagramNetwork } from './datagram.mjs';
import { utf8 } from './machine.mjs';

const root = new URL('../', import.meta.url);
// What one line may use before it is stopped: a quarter of a minute or more,
// and what the page keeps of the output.
const INSTRUCTIONS = 10_000_000_000;
const OUTPUT_BYTES = 1024 * 1024;
// Interactive, so that Ctrl+C returns to the next line instead of ending the
// shell. The page edits and shows the line, and `!` in it is only a character.
const SHELL = ['/bin/sh', '--noediting', '+H', '-i'];
const PROMPTS = ['PS1=', 'PS2='];
// The browser's clock as POSIX writes it: <+09>-09
function zone(ahead = -new Date().getTimezoneOffset()) {
  const pad = (n) => String(Math.floor(n)).padStart(2, '0'),
    size = Math.abs(ahead),
    time = pad(size / 60) + ':' + pad(size % 60);
  return 'TZ=<' + (ahead < 0 ? '-' : '+') + time.replace(/:(00)?/, '') + '>' + (ahead < 0 ? '' : '-') + time;
}
let input,
  job,
  booting = false,
  waiting = false;
let network, unix;
import { UnixDisplay } from './unix-display.mjs';
async function start() {
  booting = true;
  const config = await bundleConfig('linux.json');
  const [module, files, {JitHost}, {LinuxJob, BASE_ENV}, {TerminalInput}, {WebNetwork}] = await Promise.all([
    checked(new URL('cpu.wasm', root), config.cpu).then((r) =>
      WebAssembly.compileStreaming(r)
    ),
    mount(root, config, (percent) => postMessage({ type: 'mount', percent })),
    import(new URL('kwemu-jit.mjs', root)),
    import('./process.mjs'), import('./pipe.mjs'), import('./web-network.mjs')
  ]);
  const profileSize = files.api.gtk_launch_profile();
  if (!profileSize || profileSize > 4096) throw Error('IOOS のアプリ起動設定を読み込めません。');
  const profile = JSON.parse(new TextDecoder().decode(
    new Uint8Array(files.api.memory.buffer, files.api.path_buffer(), profileSize)
  )).process;
  let outputBytes = 0,
    halted = false;
  // An interactive shell first says that this terminal has no job control.
  // That only matters if it does not get as far as asking for a line.
  let starting = [];
  const print = (fd, bytes) => postMessage({ type: 'output', fd, bytes: bytes.slice() });
  const halt = (reason) => {
    if (halted) throw Error(reason);
    halted = true;
    print(2, utf8.encode('\n' + reason + '\n'));
    job.halt();
  };
  input = new TerminalInput((program) => {
    waiting = true;
    starting = null;
    outputBytes = 0;
    halted = false;
    job.startCommand(INSTRUCTIONS);
    postMessage({
      type: 'input',
      program,
      compiled: job.compiled,
      jitFailures: job.jitFailures
    });
  });
  job = new LinuxJob(
    { module, JitHost },
    files,
    (fd, bytes) => {
      if (starting) return starting.push([fd, bytes.slice()]);
      if (outputBytes > OUTPUT_BYTES) return;
      outputBytes += bytes.length;
      if (outputBytes <= OUTPUT_BYTES) print(fd, bytes);
      else halt('出力が 1 MiB に達したので、実行を止めました。');
    },
    input,
    network,
    new WebNetwork(config.allowed_origins, root),unix
  );
  postMessage({
    type: 'mounted',
    profile,
    commands: config.commands?.list ?? [],
    source:config.boot.source,
    kernel: config.boot.kernel_sha256,
    archive: config.boot.archive_sha256,
    bytes: config.archive.size
  });
  job.exhausted = () => halt('命令数の上限に達したので、実行を止めました。');
  const code = await job.run(SHELL[0], SHELL, [...BASE_ENV, ...PROMPTS, zone()]);
  for (const [fd, bytes] of starting ?? []) print(fd, bytes);
  postMessage({
    type: 'exit',
    code,
    compiled: job.compiled,
    jitFailures: job.jitFailures
  });
}
self.onmessage = ({ data }) => {
  if(data.type==='network' && !network && !booting) {
    booting=true;
    WebAssembly.instantiate(data.module,{kagiroi:{kernel_syscall:()=>-1,syscall:()=>-1}}).then(({exports})=>{
      network=new DatagramNetwork(exports,packet=>postMessage({type:'native-datagram',...packet},[packet.bytes.buffer]));
      unix = new UnixDisplay(data.display,
        frame => postMessage({type:'frame',frame}, [frame.rgba.buffer]),
        inputToken => postMessage({type:'surface-closed',inputToken}));
      if (!network.capacity) throw Error('NetworkOS が起動できません。');
      booting=false;postMessage({type:'network-ready'});
    }).catch(e=>postMessage({type:'error',message:e.message}));
    return;
  }
  if (data.type === 'start' && network && !booting) {
    start().catch((e) => postMessage({ type: 'error', message: e.message }));
    return;
  }
  if(data.type==='native-endpoint') {
    const accepted=network?.setEndpoint(data.endpoint) ?? false;
    if(data.ack){data.ack.postMessage(accepted);data.ack.close();}
    return;
  }
  if(data.type==='native-reply') {network?.receiveReply(data.pid,data.request,data.bytes);return;}
  if (data.type === 'pointer') { unix?.pointer(data); return; }
  if (data.type === 'interrupt') { job?.interrupt(); return; }
  if (!input || !waiting) return;
  if (data.type === 'eof') {
    waiting = false;
    input.end();
    return;
  }
  if (
    data.type === 'line' &&
    typeof data.text === 'string' &&
    data.text.length <= 16384
  ) {
    waiting = false;
    input.push(utf8.encode(data.text + '\n'));
  }
};
