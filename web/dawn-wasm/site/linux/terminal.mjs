import { NO_USERLAND } from '../console.mjs';
import { surfacePoint } from '../spatial/viewport.mjs';

const el = (id) => document.getElementById(id);
const output = el('output'),
  field = el('command'),
  status = el('linux-status');
let desktopReady = false, networkModule, displayModule, presentWindow, standby, networkPermits;
let nativeEndpoint, sendToNative;
const networkReady=new WeakSet();
export async function setNativeEndpoint(port,pid) {
  const w=worker || standby;
  if(!port) {
    if(nativeEndpoint?.pid===pid) {
      nativeEndpoint=null;
      w?.postMessage({type:'native-endpoint',endpoint:null});
    }
    return;
  }
  const endpoint={port,pid};
  nativeEndpoint=endpoint;
  if(!w || !networkReady.has(w)) return; // No Linux sockets exist. Its next Worker installs this reservation first.
  const channel=new MessageChannel();
  try {
    const accepted=await new Promise(resolve=>{
      const timer=setTimeout(()=>resolve(false),5000);
      channel.port1.onmessage=({data})=>{clearTimeout(timer);resolve(data===true);};
      w.postMessage({type:'native-endpoint',endpoint,ack:channel.port2},[channel.port2]);
    });
    if(!accepted || nativeEndpoint!==endpoint) throw Error('同じタブで通信ポートを確保できません。');
  } finally {channel.port1.close();}
}
function prepareNetwork(attempt) {
  if (!networkPermits()) throw Error('NetworkOS を利用する権限がありません。');
  const w=new Worker(new URL('./worker.mjs',import.meta.url),{type:'module'});
  standby=w;
  return new Promise((resolve,reject)=>{
    const fail=message=>{
      clearTimeout(timer);
      if (standby===w) { standby=null; w.terminate(); }
      reject(Error(message));
    };
    if (attempt) attempt.cancel = fail;
    const timer=setTimeout(()=>fail('NetworkOS の起動がタイムアウトしました。'),15000);
    w.onerror=e=>fail(e.message || 'NetworkOS の起動に失敗しました。');
    w.onmessageerror=()=>fail('NetworkOS からの応答を読み取れませんでした。');
    w.onmessage=({data})=>{
      if (w !== standby) return;
      if(data.type==='network-ready'){
        clearTimeout(timer);networkReady.add(w);
        try {
          if(nativeEndpoint) w.postMessage({type:'native-endpoint',endpoint:nativeEndpoint});
        } catch (error) { fail(error.message); return; }
        resolve(w);
      }
      else if(data.type==='error')fail(data.message);
    };
    try { w.postMessage({type:'network',module:networkModule,display:displayModule}); }
    catch (error) { fail(error.message); }
  });
}
export async function startNetwork(module, permits,display,present,sendDatagram) {
  sendToNative=sendDatagram;
  networkModule=module;networkPermits=permits;displayModule=display;presentWindow=present;
  await prepareNetwork();
}

let gtkCommand, liveSurface = 0, nativeWindowPid;
// Only the buffer currently presented by a live producer occupies the
// browser display slot. A cached diagnostic frame has no window.
export function currentWindowKind() {
  if (nativeWindowPid !== undefined) return 1;
  return liveSurface ? 2 : 0;
}
function updateWindow() {
  const figure = el('last-window'), canvas = el('wayland-frame');
  const live = nativeWindowPid !== undefined || (liveSurface !== 0 && Number(canvas.dataset.inputToken) === liveSurface);
  figure.hidden = !live && !(location.hash === '#native' && canvas.dataset.renderer && !canvas.dataset.inputToken);
  figure.querySelector('figcaption').textContent = live ? canvas.getAttribute('aria-label') : '最後に描画したウィンドウ';
}
export function nativeWindowClosed(pid) {
  if (nativeWindowPid !== pid) return;
  nativeWindowPid = undefined;
  updateWindow();
}
export function windowPresented(frame, pid) {
  nativeWindowPid = pid;
  liveSurface = frame.inputToken || 0;
  updateWindow();
}
let worker = null,
  waiting = false,
  reading = false,
  started = false,
  decoders = {},
  history = [],
  historyIndex = 0,
  commands = [];
let userland = true, opening = null, desktopLine = null;
const LINE_OUTPUT_BYTES = 4096;
const utf8 = new TextEncoder();

// A bundle packaged without the Linux userland has no terminal to offer.
export function setLinuxUserland(included) {
  userland = included;
  el('linux-tab').hidden = !included;
  if (!included) {
    if (opening || worker) stop(NO_USERLAND);
    status.textContent = NO_USERLAND;
  }
  controls();
}
function controls() {
  field.disabled = !waiting;
  el('run').disabled = !waiting;
  el('gtk-demo').disabled = !waiting || !gtkCommand;
  el('eof').disabled = !waiting;
  el('interrupt').disabled = !started;
  el('open').disabled = !desktopReady || Boolean(worker || opening) || !userland;
  el('linux-stop').disabled = !worker && !opening;
}
function print(text) {
  if (!text) return;
  output.append(document.createTextNode(text));
  if (output.textContent.length > 1024 * 1024)
    output.textContent = output.textContent.slice(-512 * 1024);
  output.scrollTop = output.scrollHeight;
}
// Keep the existing terminal scrollback limit and bound the desktop reply separately.
// Decode each stream before combining them so a split UTF-8 sequence survives.
function receiveOutput(text) {
  print(text);
  if (desktopLine?.sent && desktopLine.output.length <= LINE_OUTPUT_BYTES)
    desktopLine.output += text.slice(0, LINE_OUTPUT_BYTES + 1 - desktopLine.output.length);
}
function flushOutput() {
  for (const decoder of Object.values(decoders)) receiveOutput(decoder.decode());
}
function lineResult(outputText, exitCode) {
  const exit = exitCode === undefined ? '' : 'シェルの終了コード ' + exitCode;
  const text = outputText + (exit && outputText && !outputText.endsWith('\n') ? '\n' : '') + exit;
  if (utf8.encode(text).length <= LINE_OUTPUT_BYTES) return text;
  const suffix = '\n…（出力を省略。全部は F2 の「Linux 端末」に出ています）' + (exit ? '\n' + exit : '');
  const bytes = new Uint8Array(LINE_OUTPUT_BYTES - utf8.encode(suffix).length);
  const { written } = utf8.encodeInto(outputText, bytes);
  return new TextDecoder().decode(bytes.subarray(0, written)) + suffix;
}
function finishLine(error, exitCode) {
  const line = desktopLine;
  if (!line) return;
  desktopLine = null;
  clearTimeout(line.timer);
  line.signal?.removeEventListener('abort', line.abort);
  if (error) line.reject(Error(error));
  else line.resolve(lineResult(line.output, exitCode));
}
function stop(message = 'Linux 端末を停止しました。', exitCode) {
  const attempt = opening;
  opening = null;
  attempt?.cancel?.(message);
  gtkCommand = undefined;
  worker?.terminate();
  worker = null;
  liveSurface = 0;
  heldButtons.clear();
  updateWindow();
  waiting = reading = started = false;
  flushOutput();
  if (Number.isInteger(exitCode) && desktopLine?.sent) finishLine(null, exitCode);
  else finishLine(message || 'Linux 端末が予期せず終了しました。');
  controls();
  status.textContent = message;
}

// The shell takes the interrupt too and then asks for its next line.
function interrupt() {
  if (!started) return;
  if (waiting) field.value = '';
  print('^C');
  worker.postMessage({ type: 'interrupt' });
}

function submitLine(text) {
  waiting = false;
  controls();
  status.textContent = '実行中';
  print('$ ' + text + '\n');
  try { worker.postMessage({ type: 'line', text }); }
  catch (error) { stop('Linux 端末へ送信できませんでした。' + error.message); }
}
function submitDesktopLine(line) {
  if (!networkPermits()) { stop('Linux 端末を利用する権限がありません。'); return; }
  clearTimeout(line.timer);
  line.sent = true;
  line.timer = setTimeout(() => {
    // Do not resend or let another sender take over before a real input event.
    if (desktopLine === line) finishLine('Linux 端末の応答がタイムアウトしました。実行状況は Linux 端末で確認してください。');
  }, 30000);
  submitLine(line.text);
}

// The next input request can come from /bin/sh or a running program (e.g. cat).
// A program's keeps the line open: it can go on in the Linux terminal, or
// Ctrl+C ends it. The only exit code we report is the shell's own.
export async function runLinuxLine(text, signal) {
  if (!userland) throw Error(NO_USERLAND);
  if (!desktopReady || !networkPermits?.()) throw Error('Linux 端末を利用できる状態ではありません。');
  if (desktopLine || opening || (worker && (!waiting || reading)))
    throw Error('Linux 端末は使用中です。F2 の「Linux 端末」で続けるか、中断してください。');
  if (typeof text !== 'string' || text.length > 16384 || /[\r\n\0]/.test(text))
    throw Error('Linux 端末には 16,384 文字以内の 1 行を入力してください。');
  if (signal?.aborted) throw Error('Linux 端末への送信を中止しました。');
  return new Promise((resolve, reject) => {
    const line = { text, signal, resolve, reject, sent: false, output: '' };
    line.abort = () => {
      if (desktopLine !== line) return;
      if (line.sent) interrupt();
      else stop('Linux 端末の起動を中止しました。');
    };
    signal?.addEventListener('abort', line.abort, {once: true});
    desktopLine = line;
    if (waiting) submitDesktopLine(line);
    else {
      line.timer = setTimeout(() => {
        if (desktopLine === line && !line.sent) stop('Linux 端末の起動がタイムアウトしました。送信していません。');
      }, 90000);
      openShell();
    }
  });
}

async function openShell() {
  if (opening || worker || !desktopReady || !userland) return;
  const attempt = {};
  opening = attempt;
  controls();
  let w;
  try { w = standby || await prepareNetwork(attempt); }
  catch (error) {
    if (opening === attempt) stop('Linux 端末の準備に失敗しました。' + error.message);
    return;
  }
  if (opening !== attempt) return;
  opening = null;
  standby = null;
  worker = w;
  if (!desktopReady || !networkPermits()) { stop('Linux 端末を利用する権限がありません。'); return; }
  decoders = { 1: new TextDecoder(), 2: new TextDecoder() };
  el('identity').replaceChildren();
  status.textContent = '起動ファイルを読み込んでいます…';
  controls();
  w.onerror = (e) => {
    if (w === worker) stop(e.message || '起動に失敗しました。');
  };
  w.onmessageerror = () => {
    if (w === worker) stop('Linux 端末からの応答を読み取れませんでした。');
  };
  w.onmessage = ({ data }) => {
    if (w !== worker) return;
    switch (data.type) {
      case 'native-datagram': {
        const {pid,port,request,sourcePort,bytes}=data;
        if(!networkPermits() || pid!==nativeEndpoint?.pid || port!==nativeEndpoint.port) break;
        sendToNative(bytes,sourcePort,pid).then(reply=>{
          if(w===worker) w.postMessage({type:'native-reply',pid,request,bytes:reply},[reply.buffer]);
        }).catch(()=>{if(w===worker) w.postMessage({type:'native-reply',pid,request});});
        break;
      }
      case 'surface-closed':
        if (liveSurface === data.inputToken) {
          liveSurface = 0;
          heldButtons.clear();
          updateWindow();
        }
        break;
      case 'frame':
        if(networkPermits())presentWindow(data.frame);break;
      case 'mount':
        status.textContent =
          'ファイルシステムを読み込み中 ' + data.percent + '%';
        break;
      case 'mounted':
        if (data.profile.args.length === 1 && data.profile.args[0] === '/usr/bin/gtk4-demo' &&
            data.profile.env.every(v => /^[A-Z_][A-Z_0-9]*=[a-z0-9_-]+$/.test(v))) {
          gtkCommand = [...data.profile.env, ...data.profile.args].join(' ');
        }
        commands = data.commands.map(([name]) => name);
        el('linux-commands').hidden = !commands.length;
        el('linux-commands').querySelector('dl').replaceChildren(...data.commands.flatMap(([name, about]) => {
          const dt = document.createElement('dt'),
            dd = document.createElement('dd');
          dt.textContent = name;
          dd.textContent = about;
          return [dt, dd];
        }));
        for (const [title, text] of [
          ['イメージの取得元', data.source==='paired_build'?'同じビルドで生成':'指定済みのイメージ'],
          ['ネイティブカーネル SHA-256', data.kernel],
          ['rootfs SHA-256', data.archive],
          ['アーカイブ容量', (data.bytes / 1048576).toFixed(2) + ' MiB']
        ]) {
          const dt = document.createElement('dt'),
            dd = document.createElement('dd');
          dt.textContent = title;
          dd.textContent = text;
          el('identity').append(dt, dd);
        }
        break;
      case 'input':
        el('jit').textContent = data.compiled + ' ブロック';
        flushOutput();
        waiting = started = true;
        reading = Boolean(data.program);
        if (desktopLine && !desktopLine.sent) {
          submitDesktopLine(desktopLine);
          break;
        }
        // A program that waits for a person is no terminal that hangs.
        if (reading) clearTimeout(desktopLine?.timer);
        else finishLine();
        status.textContent = '入力待ち';
        controls();
        if (location.hash === '#linux') field.focus();
        break;
      case 'output':
        receiveOutput(decoders[data.fd].decode(data.bytes, { stream: true }));
        break;
      case 'exit':
        if (desktopLine && !desktopLine.sent)
          stop('送信前にシェルが終了しました。終了コード ' + data.code);
        else stop('シェルの終了コード ' + data.code, data.code);
        break;
      case 'error':
        stop(data.message);
        break;
    }
  };
  try {
    w.postMessage({type:'native-endpoint',endpoint:nativeEndpoint});
    w.postMessage({ type: 'start' });
  } catch (error) { stop('Linux 端末の起動に失敗しました。' + error.message); }
}
el('open').onclick = openShell;
el('gtk-demo').onclick = () => {
  if (!waiting || !gtkCommand) return;
  field.value = gtkCommand;
  el('command-form').requestSubmit();
};
el('command-form').onsubmit = (e) => {
  e.preventDefault();
  if (!waiting) return;
  const text = field.value;
  field.value = '';
  history.push(text);
  if (history.length > 100) history.shift();
  historyIndex = history.length;
  submitLine(text);
};
// Completes the name of a command in front of the caret. Where there is
// nothing to complete, Tab still moves on to the next control.
function complete() {
  const caret = field.selectionStart,
    word = /(?:^|[|;&(])\s*([a-z]+)$/.exec(field.value.slice(0, caret))?.[1];
  const found = word ? commands.filter((name) => name.startsWith(word)) : [];
  if (!found.length) return false;
  let end = word.length;
  while (found.every((name) => name.length > end && name[end] === found[0][end])) end++;
  field.setRangeText(found[0].slice(word.length, end) + (found.length === 1 ? ' ' : ''), caret, caret, 'end');
  if (found.length > 1 && end === word.length) print(found.join('  ') + '\n');
  return true;
}
field.onkeydown = (e) => {
  if (e.key === 'Tab' && !e.shiftKey && !e.isComposing && complete()) e.preventDefault();
  if (e.key === 'ArrowUp' && historyIndex > 0) {
    e.preventDefault();
    field.value = history[--historyIndex];
  }
  if (e.key === 'ArrowDown' && historyIndex < history.length) {
    e.preventDefault();
    field.value = history[++historyIndex] || '';
  }
};
el('eof').onclick = () => {
  if (waiting) {
    waiting = false;
    controls();
    worker.postMessage({ type: 'eof' });
  }
};
el('interrupt').onclick = interrupt;
addEventListener('keydown', (e) => {
  if (e.key !== 'c' || !e.ctrlKey || e.altKey || e.metaKey || e.isComposing || location.hash !== '#linux') return;
  // What is selected is copied instead.
  const marked = document.activeElement === field ? field.selectionStart !== field.selectionEnd : String(getSelection());
  if (!started || marked || document.querySelector('dialog:modal')) return;
  e.preventDefault();
  interrupt();
});
el('clear').onclick = () => output.replaceChildren();
el('linux-stop').onclick = () => stop('停止しました。');
addEventListener('pagehide', () => stop('停止しました。'));

// An open Linux session has state that the standby worker cannot rebuild.
export function networkIdle() {
  return !worker && !opening && !desktopLine && !nativeEndpoint && !currentWindowKind();
}
export function suspendNetwork(replace) {
  if (!networkIdle()) throw Error('通信中のアプリまたは端末があります。');
  desktopReady=false;
  controls();
  if (replace) {
    standby?.terminate();
    standby=null;
  }
}

export function setDesktopReady(value, message) {
  desktopReady = value;
  if (!value) {standby?.terminate();standby=null;stop(message);}
  controls();
}

const tools = el('tools');
const fullscreen=el('fullscreen');
if (document.fullscreenEnabled) {
  fullscreen.hidden=false;
  fullscreen.onclick=async()=>{
    try {
      if (document.fullscreenElement) await document.exitFullscreen();
      else await document.documentElement.requestFullscreen();
    } catch (error) { el('desktop-status').textContent=error.message; }
    if (!el('desktop-line').disabled) el('desktop-line').focus({preventScroll:true});
  };
  document.addEventListener('fullscreenchange',()=>{
    fullscreen.textContent=document.fullscreenElement?'全画面表示を終了':'全画面表示';
  });
}
function openTools() {
  tools.open = true;
  tools.querySelector('[aria-current]')?.focus();
}
el('desktop-viewport').addEventListener('contextmenu', e => { e.preventDefault(); openTools(); });
addEventListener('keydown', e => {
  if (e.key !== 'F2' && e.key !== 'Escape') return;
  // Escape dismisses just the active sheet. Let the browser cancel it
  // without also switching away from the document underneath.
  if (e.isComposing || e.defaultPrevented || e.repeat || el('city-root').classList.contains('city-wide') ||
      el('desktop-controls').inert || document.querySelector('dialog:modal')) return;
  if (e.key === 'F2') {
    e.preventDefault();
    openTools();
  } else if (e.key === 'Escape' && !tools.open && !el('tool-window').hidden) {
    location.hash='dawn';
  } else if (e.key === 'Escape' && tools.open) {
    e.preventDefault();
    tools.open = false;
    if (document.body.classList.contains('in-city')) el('city-flight').focus({preventScroll:true});
    else if (!el('desktop-line').disabled) el('desktop-line').focus({preventScroll:true});
  }
});
tools.querySelector('nav').addEventListener('click', () => { tools.open = false; });
function selectWorkspace(event) {
  const local=event?.type==='dawnviewchange';
  const terminal = !local && location.hash === '#linux';
  const native = !local && location.hash === '#native';
  const notes = !local && location.hash==='#notes';
  const city=local?document.body.classList.contains('in-city'):/^#city(?:\/|$)/.test(location.hash);
  const desktop=!(terminal || native || notes);
  el('tool-window').hidden = desktop;
  el('tool-title').textContent = notes ? 'メモ' : native ? 'Kagiroi アプリ' : terminal ? 'Linux 端末' : '';
  el('workspace-surface').classList.toggle('console-output', !notes);
  tools.open = false;
  el('notes-controls').hidden = !notes;
  el('note').hidden = !notes;
  el('output').hidden = !terminal;
  el('terminal-controls').hidden = !terminal;
  el('native-controls').hidden = !native;
  el('native-output').hidden = !native;
  updateWindow();
  for (const [role, current] of [['city-tab',city], ['dawn-tab',desktop && !city],['notes-tab', notes], ['linux-tab', terminal], ['native-tab',native]]) {
    if (current) el(role).setAttribute('aria-current', 'page');
    else el(role).removeAttribute('aria-current');
  }
  if (terminal && waiting) field.focus();
  else if (desktop && !city && desktopReady) el('desktop-line').focus({preventScroll:true});
}
addEventListener('hashchange', selectWorkspace);
addEventListener('dawnviewchange',selectWorkspace);
selectWorkspace();
controls();

const windowSurface = el('wayland-surface');
const pointerButtons = [0x110, 0x112, 0x111];
const heldButtons = new Set();
for (const [event, op] of [
  ['pointermove', 0], ['pointerdown', 1], ['pointerup', 2],
  ['pointerleave', 3], ['pointercancel', 3]
]) {
  windowSurface.addEventListener(event, e => {
    const surface=el('wayland-frame');
    const inputToken = Number(surface.dataset.inputToken);
    if (!worker || !inputToken || inputToken !== liveSurface || !networkPermits() || !e.isPrimary) return;
    const button = pointerButtons[e.button] ?? 0;
    if ((op === 1 || op === 2) && !button) return;
    const box = surface.getBoundingClientRect();
    if (!box.width || !box.height) return;
    const [x,y] = surfacePoint(e,box,surface.width,surface.height).map(Math.floor);
    const send = (op, button) => worker.postMessage({type:'pointer', op, x, y, button, inputToken});
    if (op === 1) {
      heldButtons.add(button);
      surface.setPointerCapture(e.pointerId);
    }
    if (op === 2) heldButtons.delete(button);
    if (event === 'pointercancel') {
      for (const held of heldButtons) send(2, held);
      heldButtons.clear();
    }
    send(op, button);
  });
}
