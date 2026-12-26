import { connectParts,refreshParts } from './dawn-parts.mjs';
import { wearLook } from './look.mjs';
import { presentNote } from './city/painter.mjs';
import { activity, shiftMonitor } from './city/activity.mjs';
import { mountCity } from './city/city.mjs';
import { deviceUsage } from './city/usage-window.mjs';
import { kanaWindow } from './city/kana.mjs';
import {openDesktopDevice,desktopViewport} from './desktop-device.mjs';
import {surfacePoint,watchDensity} from './spatial/viewport.mjs';
import { bootModules, firstWindowClient, recoveryBoot } from './boot-modules.mjs';
import { nativeConsole } from './native.mjs';
import { bounded, execute } from './console.mjs';
import { presenter } from './present.mjs';
import { networkIdle, suspendNetwork, runLinuxLine, setDesktopReady, setLinuxUserland, setNativeEndpoint, startNetwork, windowPresented, nativeWindowClosed, currentWindowKind } from './linux/terminal.mjs';
import { exportProject, initial, MAX_NOTE_BYTES, metricText } from './workspace.mjs';
import {bytes, plainText} from './document-search.mjs';
import {changeShelf, confirmsChange, sameState} from './documents.mjs';
import {studio} from './cpp/window.mjs';
import {programs} from './foreign/window.mjs';
import {capture,changes} from './note-output.mjs';
import {documentWindow} from './document-window.mjs';
const el = id => document.getElementById(id);
// In a page of its own the desktop keeps clear of a phone's home indicator
// and notch itself (style.css); framed by another page, that page does.
if (window.top===window) document.documentElement.classList.add('own-window');
const note = el('note'), side = el('side'), light = el('light'), status = el('status');
const ctx = el('surface').getContext('2d');
let nativeApps;
const serviceDomains = new Set();
let display, storage, state, entry, writable = false, canRestore = false;
let dirty = false, busy = false, stopped = false, composing = false;
let recovering = false, restartServices, editorEpoch = 0, probing = 0;
let serial = 0, queued=0, editTail=Promise.resolve(), city;
let revision = 0, documentEdit = 0, unconfirmedWrite = null, runtimePanel, outputUndo;
const inputs = {sent:0, acknowledged:0, failed:0};
const checkDownload = document.createElement('button');
checkDownload.type = 'button';
checkDownload.id = 'check-download';
checkDownload.hidden = true;
checkDownload.textContent = '保存先を確認した';
el('export').after(checkDownload);
const uncertain = '保存結果は未確認です。再送せず、メモを書き出してから保存版を確認してください。';
const observed=activity(), monitor=shiftMonitor(el('exchange-report'));
const cityOpen=()=>city ? document.body.classList.contains('in-city') : /^#city(?:\/|$)/.test(location.hash);
const usage=deviceUsage(()=>Boolean(state && writable && !stopped && !recoveryBoot));
const kana=kanaWindow({note,button:el('kana-toggle'),pane:el('kana-pane'),reading:el('kana-reading'),
  list:el('kana-list'),notice:el('kana-help'),learning:usage.learning,committed:usage.committed,
  editable:()=>Boolean(state && writable && !stopped && !busy && !composing),
  preview:text=>{
    controls();
    if (text!==undefined && !stopped) drawEdit(text===null?null:{isComposing:true},text);
  }});
note.addEventListener('compositionstart',()=>{composing=true;controls();});
note.addEventListener('compositionend',()=>{composing=false;controls();});
const waiting = new Map();
// At most one undelivered result per terminal. Only pre-dispatch refusals
// may wait for a slot. Never repeat an application or Linux command.
const pendingResults = [];
const serviceLinks = new WeakMap();
const notebook={
  read() {
    if(!state || stopped || busy || composing || kana.active() || location.hash!=='#notes' ||
        el('tool-window').hidden || note.disabled)
      throw Error('メモを開き、処理または変換を終えてください。');
    return note.value;
  },
  capture() {
    const text=notebook.read();
    return capture({id:entry?.id,edit:documentEdit,text,start:note.selectionStart,end:note.selectionEnd});
  },
  append(text,ticket=notebook.capture(),replace=false) {
    const before=notebook.writable();
    const {start,end,insert,next}=changes(ticket,before,text,replace);
    if (next===before.text) return;
    note.setRangeText(insert,start,end,replace?'select':'end');
    note.dispatchEvent(new Event('input',{bubbles:true}));
    outputUndo={before,after:next,edit:documentEdit};
    controls();
  },
  writable() {
    const now=notebook.capture();
    if (!writable || note.readOnly || unconfirmedWrite) throw Error('先に保存状態と編集権を確認してください。');
    return now;
  }
};
const undoOutput=el('undo-output');
function canUndoOutput() {
  return outputUndo && outputUndo.edit===documentEdit && outputUndo.before.id===entry?.id &&
    outputUndo.after===note.value;
}
undoOutput.onclick=()=>{
  try {
    notebook.writable();
    if (!canUndoOutput()) throw Error('ほかの編集があるため取り消せません。');
    const {before}=outputUndo;
    note.value=before.text;
    note.setSelectionRange(before.start,before.end);
    note.dispatchEvent(new Event('input',{bubbles:true}));
    note.focus();
  } catch (error) { status.textContent=error.message; }
};
const cpp = studio({notebook,download});
el('open-cpp').onclick=()=>cpp.show().catch(e=>{ status.textContent=e.message; });
const atRisk = () => cpp.dirty() || dirty || composing || kana.active() || unconfirmedWrite !== null;
addEventListener('beforeunload',event=>{
  if (atRisk()) {
    event.preventDefault();
    event.returnValue=true;
  }
});
// Replies to earlier edits can arrive between pointerdown and pointerup.
// Replacing the text node under the pointer can cancel a WebKit click.
function buttonLabel(id,text) {
  const button=el(id);
  if(button.textContent!==text)button.textContent=text;
}
function controls() {
  el('desktop-viewport').dataset.unsaved=String(atRisk());
  el('view-documents').disabled = !entry || busy || stopped || recovering || composing || kana.active() || Boolean(unconfirmedWrite);
  el('restart-services').disabled = el('restart-display').disabled =
    !restartServices || el('view-documents').disabled;
  el('open-cpp').disabled=el('view-documents').disabled;
  el('open-filter').disabled=el('view-documents').disabled || !el('open-filter').onclick;
  if (!canUndoOutput()) outputUndo=null;
  undoOutput.hidden=!outputUndo;
  undoOutput.disabled=el('view-documents').disabled || !writable;
  el('kana-toggle').disabled=!state || busy || stopped || !writable;
  for (const name of ['side','light','generate','import']) el(name).disabled = !state || busy || stopped || !writable || kana.active();
  // A failed reattachment must leave the original text selectable for rescue.
  note.disabled = !state || (stopped && !atRisk());
  // Saving commits the snapshot already sent. Work on the next version
  // can continue while the previous response is in flight.
  note.readOnly = stopped || !writable || (busy && unconfirmedWrite?.op !== 'save');
  el('device-usage').disabled = !city || !state || busy || stopped || composing || kana.active();
  el('rescue').disabled = !city || !state || busy || stopped || composing || kana.active();
  el('save').disabled = !writable || !dirty || busy || stopped || kana.active() || unconfirmedWrite !== null;
  el('restore').disabled = !writable || !canRestore || busy || stopped || kana.active() || unconfirmedWrite !== null;
  // The live status can later describe a different action. These labels
  // retain an outstanding result independently until it is resolved.
  buttonLabel('save',unconfirmedWrite ? '保存（未確認）' : '保存');
  buttonLabel('export',checkDownload.hidden ? '書き出し' : '書き出し（未確認）');
  checkDownload.disabled = !state || busy || stopped || kana.active();
  const available = MAX_NOTE_BYTES - bytes(note.value);
  el('note-space').textContent = (available < 0 ? '超過 ' : '残り ') + Math.abs(available).toLocaleString('ja-JP') + ' B';
  el('note-space').dataset.full = String(available < 0);
  el('import').disabled ||= Boolean(unconfirmedWrite) || composing;
  el('save').disabled ||= available < 0 || composing;
  el('restore').disabled ||= composing;
  el('export-text').disabled = checkDownload.disabled || !checkDownload.hidden || composing;
  el('export').disabled = el('export-text').disabled || available < 0;
  if (recovering) {
    for (const id of ['save','restore','generate','import','export','export-text','side','light','device-usage','rescue'])
      el(id).disabled=true;
  }
  runtimePanel?.update();
}
function halt(text) {
  // What exists now and is reclaimed below, for the boot record.
  const reclaimed = stopped ? null : {workers: serviceWorkers.size, units: serviceDomains.size, waits: waiting.size};
  stopped = true;
  runtimePanel?.close();
  city?.destroy();
  el('city-link').hidden=true;
  el('desktop-status').classList.remove('sr-only');
  el('dawn-desktop').classList.remove('interactive');
  el('boot-choice').hidden = false;
  clearTimeout(frameTimer);cancelAnimationFrame(frameRequest);
  desktopGpu?.stop();desktopGpu?.cursor(null);
  el('desktop-line').disabled=true;el('desktop-send').disabled=true;
  el('desktop-status').textContent=text;
  setDesktopReady(false, text);
  for (const controller of commandJobs.values()) controller.abort();
  commandJobs.clear();
  nativeApps?.close();
  el('native-run').disabled = true;
  el('native-program').disabled = true;
  for (const worker of serviceWorkers) worker.terminate();
  serviceWorkers.clear();
  for (const [ticket, pending] of waiting) {
    clearTimeout(pending.deadline);
    pending.link.supervisor.consume_reply(pending.link.domain.pid, ticket, true);
    pending.reject(new Error(text));
  }
  waiting.clear();
  for (const item of pendingResults.splice(0)) item.reject(new Error(text));
  for (const domain of serviceDomains) domain.retire();
  serviceDomains.clear();
  controls();
  el('stop').textContent = '開き直す';
  status.textContent = unconfirmedWrite === null ? text : text + ' 保存結果は未確認です。';
  // After everything was reclaimed, so that the record says what is left.
  bootReport?.(text, reclaimed);
}
// The services' workers this page created and has not terminated.
const serviceWorkers = new Set();
// Writes the boot record: OrchestratorOS's account of the boot, and what
// only the page can say about it.
let bootReport = null;
// The launcher's policy and its receiving side are OrchestratorOS's: this
// only carries the bytes in and out of its memory.
function appLauncher(supervisor, writeInput) {
  const bytesAt = (pointer, length) => new Uint8Array(supervisor.memory.buffer, pointer, length);
  const write = writeInput ?? ((name,bytes) => bytesAt(supervisor[name](),bytes.length).set(bytes));
  return {
    // What the app's launch contract grants; null when there is no contract.
    grants(name) {
      const bytes = new TextEncoder().encode(name);
      if (!bytes.length || bytes.length > 64) return null;
      write('app_name_input',bytes);
      const bits = supervisor.app_launch(bytes.length) >>> 0;
      return bits === 0xffffffff ? null : { notifyParent: Boolean(bits & 1), network: Boolean(bits & 2) };
    },
    // The launcher's own unit, and the unit of an app: OrchestratorOS has
    // the kernel create both. Zero when it is refused.
    unit: () => supervisor.launcher_unit() >>> 0,
    spawn(name) {
      const bytes = new TextEncoder().encode(name);
      if (!bytes.length || bytes.length > 64) return 0;
      write('app_name_input',bytes);
      return supervisor.app_spawn(bytes.length) >>> 0;
    },
    notifyTake: unit => supervisor.app_notify_take(unit),
    ended(unit, outcome) { supervisor.app_ended(unit, outcome); bootReport?.(); },
    expect: (pid, trace, nonce) => supervisor.ipc_expect(pid, trace, nonce),
    recheck(pid, page) {
      if (page.length !== supervisor.ipc_page_size()) return false;
      write('ipc_page_input',page);
      return Boolean(supervisor.ipc_recheck(pid));
    },
    adopted: pid => supervisor.ipc_adopted(pid) >>> 0,
    adoptedReply(pid) {
      const length = supervisor.ipc_adopted_reply(pid) >>> 0;
      return length > supervisor.ipc_page_size() ? new Uint8Array() : bytesAt(supervisor.ipc_page_input(), length).slice();
    },
    forget: pid => Boolean(supervisor.ipc_forget(pid)),
    // One line for each step of the app that runs now.
    reset() { el('native-ipc').textContent = ''; },
    record(entry) { el('native-ipc').textContent += JSON.stringify(entry) + '\n'; }
  };
}
function call(op, fields = {}, transfer = [], target = display) {
  return new Promise((resolve, reject) => {
    const writing = ['save','restore','documents'].includes(op);
    if (writing && unconfirmedWrite !== null) throw Error(uncertain);
    const link = serviceLinks.get(target);
    if (stopped || !link?.domain.permits(2)) throw Error('サービスの権限が失効しています。');
    const ticket = link.supervisor.register_reply(link.domain.pid);
    if (!ticket && op==='desktop-result' && waiting.size) {
      pendingResults.push({send:()=>resolve(call(op,fields,transfer,target)), reject});
      return;
    }
    if (!ticket) throw Error('サービスの応答を登録できません。');
    const pending = { link, op, resolve, reject };
    if (op==='edit' && runtimePanel?.sample) pending.depth=waiting.size+1;
    waiting.set(ticket, pending);
    if (writing) {
      pending.expectedRevision = revision + 1;
      if (op === 'save') pending.note = note.value;
      if (op === 'documents') {
        pending.expectation = fields.expectation;
        fields = {action:fields.action};
      }
      unconfirmedWrite = {ticket,op,reason:'waiting'};
      status.textContent = '保存結果は未確認です。応答を待っています。';
      controls();
    }
    try {
      target.postMessage({ ...fields, op, id: ticket }, transfer);
      if (op==='checkpoint' || op==='discard-draft') pending.deadline=setTimeout(()=>{
        if (!waiting.delete(ticket)) return;
        if (link.supervisor.consume_reply(link.domain.pid,ticket,true)) pendingResults.shift()?.send();
        reject(Error('復旧記録の確定を確認できません。'));
      },15000);
      if (op==='probe') pending.deadline=setTimeout(()=>{
        if (!waiting.delete(ticket)) return;
        if (link.supervisor.consume_reply(link.domain.pid,ticket,true)) resolve({alive:false});
        else reject(Error('サービスの確認を取り消せません。'));
      },1500);
      // terminate() and self.close() need not dispatch an error event.
      // A missing edit reply is recoverable. A missing write reply never
      // authorizes a retry.
      if (restartServices && !recovering && target === display &&
          ['edit','task','import','preview-import','export','list-documents'].includes(op)) {
        const check = () => {
          if (waiting.get(ticket) !== pending || stopped || target !== display) return;
          // DisplayOS serializes the edits behind any save still in flight.
          if (unconfirmedWrite?.reason === 'waiting') pending.deadline=setTimeout(check,3000);
          else void restartServices(6,op+'-timeout');
        };
        pending.deadline = setTimeout(check,op==='edit' ? 3000 : 15000);
      }
      // DisplayOS waits up to 10 s for storage. Also bound the outer wait
      // when the display reply itself is lost. Only cancel this ticket:
      // the durable transaction may have committed and must not be repeated.
      if (writing) pending.deadline = setTimeout(() => {
        if (!waiting.delete(ticket)) return;
        unconfirmedWrite.reason = 'reply_missing';
        reject(Error(uncertain));
        if (link.supervisor.consume_reply(link.domain.pid,ticket,true)) pendingResults.shift()?.send();
      },15000);
    } catch (error) {
      // A synchronous postMessage failure dispatches nothing.
      if (writing) unconfirmedWrite = null;
      waiting.delete(ticket);
      link.supervisor.consume_reply(link.domain.pid, ticket, true);
      reject(error);
    }
  });
}
function showPlacement({placement}) {
  const label=el('panel-placement');
  const hidden=!state?.task || placement===1;
  if (label.hidden!==hidden) label.hidden=hidden;
  if (hidden || label.dataset.compact===String(placement===2)) return;
  label.dataset.compact=String(placement===2);
  const message=placement===2 ? '画面を広げると、メモの集計をデスクトップにも表示できます。' :
    'Dawn のメモパネルを表示できません。Dawn でパネル名と空き枠を確認してください。';
  label.textContent=message;
}
function showEntry(value) {
  entry = value;
  el('document-name').textContent = entry?.name || '';
}
// The look the note on the work surface was last painted in.
let noteLook;
function show(reply, syncInputs) {
  showEntry(reply.entry);
  ({ state, writable, canRestore, revision } = reply);
  if (!reply.noteDeferred) {
    presentNote(ctx,reply);
    serial=reply.serial;
    noteLook=reply.look;
    el('surface').dataset.plan=String(reply.active);
    const [x,y,w,h] = reply.rect;
    for (const field of [note, el('output'), el('native-output')]) Object.assign(field.style, {left: x/1024*100+'%', top:y/576*100+'%', width:w/1024*100+'%', height:h/576*100+'%'});
  }
  showPlacement(reply);
  el('metrics').textContent = metricText(state.task, reply.values);
  if (syncInputs) {
    note.value = state.note;
    side.value = state.side;
    light.value = state.light;
  }
  controls();
}
const draft=()=>({ note:note.value, side:side.value, light:light.value });
// Coalesce snapshots while a commit is in flight. A late receipt cannot
// protect a newer edit, a different selection or another document.
const protection=el('draft-status');
let draftCommit, protectedKey, stopping=false;
function draftStatus(phase,text='',sequence) {
  protection.hidden=!text;
  protection.textContent=text;
  protection.dataset.phase=phase;
  if (sequence) protection.dataset.sequence=String(sequence);
  else delete protection.dataset.sequence;
}
function draftFields() {
  return {documentId:entry.id,revision,snapshot:{...state,...draft()},
    selection:{start:note.selectionStart,end:note.selectionEnd,direction:note.selectionDirection}};
}
function pendingDraft() {
  if (dirty && writable && !stopped && !stopping) draftStatus('pending','復旧用の下書きを準備中');
}
async function protectDraft() {
  if (!state || !writable || stopped || stopping) return;
  if (!dirty) {
    protectedKey=undefined;
    draftStatus('clean');
    return;
  }
  if (unconfirmedWrite || bytes(note.value)>MAX_NOTE_BYTES) {
    draftStatus('unprotected','現在の入力は復旧記録に残せません。テキストで書き出せます。');
    return;
  }
  if (composing || kana.active() || queued || busy || recovering) return;
  const fields=draftFields(), key=JSON.stringify(fields);
  if (key===protectedKey) return;
  pendingDraft();
  if (draftCommit) return;
  protectedKey=undefined;
  const original=editorEpoch;
  try {
    draftCommit=call('checkpoint',fields);
    const reply=await draftCommit;
    if (!Number.isSafeInteger(reply.sequence) || reply.sequence<=0) throw Error();
    if (original===editorEpoch && dirty && !stopped && !stopping && !unconfirmedWrite &&
        key===JSON.stringify(draftFields())) {
      protectedKey=key;
      draftStatus('protected','この端末に復旧用の下書きがあります。停止すると消えます。',reply.sequence);
    }
  } catch {
    if (original===editorEpoch && dirty && !stopped && !stopping)
      draftStatus('unprotected','下書きを確認できません。保存または書き出しをしてください。');
  } finally {
    draftCommit=undefined;
    if (original!==editorEpoch || key!==JSON.stringify(draftFields())) void protectDraft();
  }
}
for (const event of ['select','selectionchange','keyup','pointerup','compositionend'])
  note.addEventListener(event,()=>{if (dirty) void protectDraft();});

async function edit(values=draft()) {
  inputs.sent++;
  try {
    const reply = await call('edit',{...values,seen:serial});
    if (reply.state?.note !== values.note || reply.sequence !== values.sequence ||
        reply.state.side !== values.side || reply.state.light !== values.light)
      throw Error('入力の応答を照合できませんでした。メモを確認してください。');
    inputs.acknowledged++;
    return reply;
  } catch (error) {
    inputs.failed++;
    throw error;
  }
}
// Keep composition events ordered. Only a completed, validated draft is
// eligible for a checkpoint. This never replays a save or external action.
function drawEdit(event,preedit=null) {
  // Keep the actual textarea alive (including its selection and undo stack).
  // The new worker receives a fresh snapshot before the queue resumes.
  if (recovering) return;
  const original = editorEpoch;
  const values=draft(), start=performance.now();
  if(preedit!==null) values.note=preedit;
  const ticket=event && monitor.issue();
  values.composing=Boolean(event?.isComposing || composing);
  values.sequence=ticket?.id;
  queued++;
  editTail=editTail.then(async()=>{
    let reply;
    try {
      if (stopped || recovering || original !== editorEpoch) return;
      reply=await edit(values);
      if (stopped || recovering || original !== editorEpoch) return;
      show(reply,false);
      const duration=performance.now()-start;
      observed.input(duration);
      if (event?.isTrusted && event.target===note) runtimePanel?.sample?.(duration,reply.dispatchDepth);
      if (values.composing && event && (preedit!==null || event.target===note))
        usage.preview(preedit!==null,duration);
      if (reply.transition) city?.transition(reply.transition);
    } catch (error) {
      if (!recovering && original === editorEpoch) status.textContent=error.message;
    } finally {
      queued--;
      if (!queued && dirty) void protectDraft();
      runtimePanel?.update();
      monitor.ack(ticket,reply,performance.now()-start,values.note);
    }
  });
}
for (const input of [note,side,light]) input.addEventListener('input', event => {
  documentEdit++;
  dirty = true;
  protectedKey=undefined;
  pendingDraft();
  status.textContent = unconfirmedWrite === null ? '未保存の変更' :
    unconfirmedWrite.reason === 'waiting' ? '前の保存結果は未確認です。入力を続けられます。' : uncertain;
  controls();
  drawEdit(event);
});
async function perform(work) {
  if (busy || stopped || recovering || !state || composing || kana.active()) return;
  busy = true;
  controls();
  try { await editTail; if (!stopped && !recovering) return await work(); }
  catch (err) { status.textContent = err.message; }
  finally { busy = false; controls(); void protectDraft(); }
}
async function changeDocument(shelf,action) {
    if (!writable || unconfirmedWrite || entry.id !== action.from || shelf.revision !== revision)
      throw Error('書類の保存状態を確認してください。');
    const editor = (await edit()).state;
    const next = changeShelf(shelf,{op:'documents',revision,action,state:editor},Date.now());
    const switching = ['create','switch','protect-restore'].includes(action.kind);
    const expectation = {next,editor:switching ? next.documents[0].current : editor};
    const reply = await call('documents',{action,expectation});
    if (switching) {
      dirty = false;
      documentEdit++;
      show(reply,true);
      if (state.task) el('request').value = state.task.request;
      status.textContent = action.save ? '前の書類を保存して開きました。' : '書類を開きました。';
    } else {
      ({revision,writable,canRestore} = reply);
      showEntry(reply.entry);
      status.textContent = dirty ? '書類を整理しました。本文は未保存です。' : '書類を整理しました。';
    }
    return reply.shelf;
}
const documents = documentWindow({
  note, status, change:(shelf,action)=>perform(()=>changeDocument(shelf,action)),
});
el('view-documents').onclick = () => perform(async()=>{
  if (unconfirmedWrite) throw Error(uncertain);
  const {shelf} = await call('list-documents');
  if (revision !== shelf.revision || shelf.documents[0].id !== entry.id)
    throw Error('書類が更新されました。開き直してください。');
  documents.open(shelf,{dirty,writable});
});
note.addEventListener('keydown',event=>{
  if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.altKey || event.isComposing) return;
  const id = {o:'view-documents',s:'save'}[event.key.toLowerCase()];
  if (id) {
    event.preventDefault();
    if (!event.repeat) el(id).click();
  }
});
el('task').onsubmit = ev => {
  ev.preventDefault();
  perform(async () => {
    await edit();
    show(await call('task', {request:el('request').value}), true);
    dirty = true;
    status.textContent = 'パネルを作成しました。保存すると次回も使えます。';
  });
};
el('save').onclick = () => perform(async () => {
  if (unconfirmedWrite) throw Error(uncertain);
  if (!dirty || !writable) return;
  await edit();
  const sent = documentEdit;
  const saved = await call('save',{caret:note.selectionStart});
  if (documentEdit === sent && !composing) {
    show(saved,true);
    dirty = false;
  } else {
    ({revision,writable,canRestore} = saved);
    showEntry(saved.entry);
    dirty = true;
  }
  status.textContent = `第 ${saved.revision} 版を保存しました。` + (dirty ? '新しい入力は未保存です。' : '');
});
el('restore').onclick = () => perform(async () => {
  if (unconfirmedWrite) throw Error(uncertain);
  if (dirty && canRestore) {
    if (!await documents.protect('restore')) return;
    const {shelf} = await call('list-documents');
    await changeDocument(shelf,{kind:'protect-restore',from:entry.id,caret:note.selectionStart});
    status.textContent = `下書きを別の書類に残し、前の保存版を第 ${revision} 版として復元しました。`;
    return;
  }
  const restored = await call('restore');
  show(restored,true); dirty = false; status.textContent = `前の内容を第 ${restored.revision} 版として復元しました。`;
});
function download(contents,type,name) {
  if (!checkDownload.hidden) throw Error('前の書き出しは未確認です。保存先を確認してください。');
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([contents], {type}));
  link.download = name;
  // A click requests a download. Browsers do not acknowledge a durable
  // write to the chosen destination. Recovery may never click it again.
  checkDownload.hidden = false;
  status.textContent = '書き出し先への保存は未確認です。ダウンロードを確認してください。';
  try { link.click(); }
  finally { setTimeout(() => URL.revokeObjectURL(link.href),1000); }
}
el('export').onclick = () => perform(async () => {
  await edit();
  const { project } = await call('export');
  download(JSON.stringify(project,null,2),'application/json','kagiroi-dawn-note.json');
});
el('export-text').onclick = () => perform(async () => {
  // Also works when an oversized draft cannot go through the panel VM.
  download(note.value,'text/plain;charset=utf-8','dawn-' + entry.id + '.txt');
});
checkDownload.onclick = () => {
  checkDownload.hidden = true;
  status.textContent = unconfirmedWrite === null ? '新しい書き出しを開始できます。' : uncertain;
  controls();
};
el('import').onclick = () => el('file').click();
el('file').onchange = () => perform(async () => {
  const file = el('file').files[0];
  el('file').value = '';
  if (!file) return;
  if (file.size > 65536) throw new Error('ファイルの上限は 64 KiB です。');
  if (unconfirmedWrite) throw Error(uncertain);
  const project = /\.txt$/i.test(file.name)
    ? exportProject({...initial(),note:plainText(await file.arrayBuffer()),side:side.value,light:light.value})
    : JSON.parse(await file.text());
  await call('preview-import',{project});
  if (dirty) {
    if (!await documents.protect('import')) return;
    const {shelf} = await call('list-documents');
    await changeDocument(shelf,{kind:'create',from:entry.id,title:'',save:true,caret:note.selectionStart});
  }
  show(await call('import',{project}),true);
  documentEdit++;
  dirty = true; status.textContent = '読み込みました。保存すると、この作業面に反映します。';
});
el('stop').onclick = async () => {
  if (stopped) return location.reload();
  if (stopping) return;
  if (!state || !writable || !dirty) return halt('停止しました。');
  if (busy || unconfirmedWrite || recovering) {
    draftStatus('unconfirmed','下書きの削除は未確認です。');
    return halt('停止しました。復旧用の下書きが残っている可能性があります。');
  }
  stopping=true;
  busy=true;
  controls();
  try {
    await call('discard-draft',{documentId:entry.id,revision});
    draftStatus('discarded');
    halt('停止しました。最後の保存版から開き直せます。');
  } catch {
    draftStatus('unconfirmed');
    halt('停止しました。下書きの削除は未確認です。');
  } finally {
    stopping=false;
  }
};
const viewport = el('desktop-viewport');
let textRect=[0,0,0,0];
const startup=new Uint32Array(7);
const elapsed=()=>Math.max(1,Math.round(performance.now()));
let desktopGpu, terminal = 0, paletteOpen = false, queuedKeys = 0, spatialMotion=true;
let paletteKeysDone = Promise.resolve(), redrawPending = false;
// Measure the unscaled desktop. The DOM follows the same unit as the
// controls in the guest, even when the desktop canvas is behind the city.
let uiScale;
function viewportSize() {
  const {width,height,density,scale}=desktopViewport(
    viewport.clientWidth,viewport.clientHeight,devicePixelRatio,desktopGpu);
  if (scale!==uiScale) {
    uiScale=scale;
    document.documentElement.style.setProperty('--dawn-ui-scale',String(scale));
  }
  return {width,height,density};
}
function sameSurface(a,b) {
  return a.width===b.width && a.height===b.height && a.density===b.density;
}
// The size of the frame on the canvas, for turning a pointer's place into the shell's.
let shown=viewportSize();
// Nothing current is on the canvas: the next frame is presented in any case.
let blank=true;
let frameTimer=0, frameRequest=0, cursorDensity=0;
let desktopReady = false,
  desktopBusy = false,
  desktopGeneration = 0n,
  desktopPainting = 0;
let desktopRuntime;
let lastSample = performance.now(), presented = 0, displayFps = 0;
function sampleFps() {
  const now = performance.now(), elapsed = now - lastSample;
  if (elapsed >= 1000) {
    displayFps = Math.round(presented * 1000 / elapsed);
    presented = 0;
    lastSample = now;
  }
  return displayFps;
}

function paintPointer(patch) {
  if (patch) desktopGpu.patch(patch);
}
// What every request for a frame tells DisplayOS about the device and the visitor.
function deviceState() {
  const line=el('desktop-line');
  return { ...viewportSize(), gpuShell:desktopGpu.motion, overlay:desktopGpu.overlay, renderer:desktopGpu.kind,
    atlasSeen:desktopGpu.atlasSerial, blank, lively:!motionPreference.matches, cityVisible:cityOpen(),
    focused:document.activeElement===line && document.hasFocus(), linux:!el('linux-tab').hidden };
}
function desktopCall(op, fields = {}, target = display) {
  return call(op, { ...deviceState(), startup, terminal, ...fields, runtime: desktopRuntime() }, [], target);
}
// DisplayOS says which of its pointer shapes fits what the pointer touches
// (an arrow, a hand over what can be carried, a bar over text). Each shape
// is drawn once at the current number of device pixels per shell unit.
const cursorImages=new Map();
let cursorArt=0;
async function loadCursor(density, art=cursorArt) {
  if (!desktopGpu.overlay || art===undefined) return;
  if (cursorDensity===density && cursorArt===art) return;
  cursorDensity=density; cursorArt=art;
  const key=art+':'+density;
  try {
    if (!cursorImages.has(key)) cursorImages.set(key,call('desktop-cursor-image',{art,size:16*density}));
    const image=await cursorImages.get(key);
    if (cursorDensity===density && cursorArt===art) desktopGpu.setCursorImage(image);
  } catch (e) { cursorImages.delete(key); cursorDensity=0; el('desktop-status').textContent=e.message; }
}
function presentFrame(reply) {
  shown={width:reply.width,height:reply.height,density:reply.density??1};
  loadCursor(shown.density,reply.art);
  desktopGpu.show(reply);
  observed.frame();
  blank=false;
  presented++;
}
// Ask for the next frame when DisplayOS said one is due: at once while
// something is on its way, after a pause while only the dots breathe.
let covered=false;
function scheduleFrame(wait) {
  clearTimeout(frameTimer);cancelAnimationFrame(frameRequest);
  if (!desktopReady || stopped || covered) return;
  const request=()=>{frameRequest=requestAnimationFrame(()=>redrawDesktop('desktop-redraw'));};
  if (wait>0) frameTimer=setTimeout(request,wait); else request();
}
// Only the H view covers the desktop. In a window the clock, panels,
// pointer and running applications still belong to the live DisplayOS.
function cityVisibility(visible,wide) {
  el('desktop-command').inert=visible;
  covered=visible && wide;
  if (covered) {
    clearTimeout(frameTimer);
    cancelAnimationFrame(frameRequest);
    desktopGpu?.stop();
  } else scheduleFrame(0);
}
// The page's own windows wear the look Dawn is drawn in.
function followLook(text) {
  if (!wearLook(text)) return;
  refreshParts();
  city?.refreshLook();
  // The note is a picture DisplayOS painted: ask for it in the new look.
  if (noteLook!==undefined && noteLook!==text) drawEdit();
}
// A job belongs to a DisplayOS editor, not to the currently focused pane.
// A completed job only delivers its result. It never resubmits the command.
const commandJobs = new Map();
let activeTicket = 0;
async function dispatchCommand(request) {
  const {ticket} = request;
  const controller = new AbortController();
  commandJobs.set(ticket, controller);
  let result;
  try {
    result = await execute(request, nativeApps, runLinuxLine, controller.signal);
  } catch (error) {
    result = bounded(String(error.message ?? error));
  }
  if (stopped || !commandJobs.has(ticket)) return;
  try {
    const reply = await desktopCall('desktop-result', { ticket, result });
    commandJobs.delete(ticket);
    if (!stopped) showDesktop(reply);
  } catch (error) {
    if (!stopped) el('desktop-status').textContent=error.message;
  }
}
let lastBounds='';
function placeCity({spatialRect:rect,width,height}) {
  if(!rect || rect[2]<=0 || rect[3]<=0 || !width || !height)return;
  const key=[width,height,...rect].join(',');
  if(lastBounds===key)return;
  lastBounds=key;
  const style=el('city-root').style;
  for(const [i,name] of ['x','y','w','h'].entries())
    style.setProperty('--city-'+name,100*rect[i]/(i%2?height:width)+'%');
}
function showDesktop(reply) {
  placeCity(reply);
  if(reply.spatial!==undefined) spatialMotion=Boolean(reply.spatial&2);
  if ((reply.spatial&1) && !cityOpen()) city?.switchView(true);
  followLook(reply.look);
  showPlacement(reply);
  desktopGeneration = reply.generation;
  // A frame that repeats the one on the canvas has nothing to present.
  if (!reply.same) presentFrame(reply);
  viewport.dataset.uiOutline=reply.outlineState;
  // Whether the layout, values or a window are still on their way in this
  // frame, and how many panes the work area has.
  viewport.dataset.motion=reply.moving?'moving':'rest';
  viewport.dataset.panes=String(reply.panes??0);
  // Where the status bar leaves room for the launcher: at its right end on
  // a display too narrow for the panel column, otherwise in its middle.
  const launcher=document.querySelector('header');
  if ((reply.slot??-1)>=0) launcher.dataset.place='end'; else delete launcher.dataset.place;
  if (reply.same) loadCursor(shown.density,reply.art);
  textRect=reply.textRect;
  terminal=reply.terminal;
  if (!queuedKeys) paletteOpen=reply.paletteOpen;
  const label=reply.paletteOpen?'コマンドパレット':'kagi-sh';
  el('desktop-line').setAttribute('aria-label',label);
  const line = el('desktop-line');
  if (reply.draft!==undefined) {
    line.value=reply.draft;
    const caret=Array.from(reply.draft).slice(0,reply.caret).join('').length;
    line.setSelectionRange(caret,caret);
  }
  for (const ticket of reply.closed) {
    const controller=commandJobs.get(ticket);
    commandJobs.delete(ticket);
    controller?.abort();
  }
  if (activeTicket !== reply.ticket) {
    activeTicket=reply.ticket;
    line.setAttribute('aria-busy', String(Boolean(activeTicket)));
    el('desktop-status').textContent=activeTicket ? '実行中　Ctrl+C で停止' : '';
  }
  if (reply.request && !stopped) void dispatchCommand(reply.request);
  const log = el('desktop-transcript');
  if (reply.transcript!==undefined && log.textContent !== reply.transcript) log.textContent = reply.transcript;
  scheduleFrame(reply.wait??1000);
}
el('desktop-command').onsubmit = async (event) => {
  event.preventDefault();
  if (!desktopReady || stopped || desktopBusy || activeTicket || paletteOpen) return;
  const line = el('desktop-line'),
    command = line.value;
  desktopBusy = true;
  line.readOnly = true;
  el('desktop-send').disabled = true;
  try {
    const reply = await desktopCall('desktop-command', { command });
    if (stopped) return;
    el('desktop-status').textContent = '';
    showDesktop(reply);
  } catch (e) {
    el('desktop-status').textContent = e.message;
  } finally {
    desktopBusy = false;
    line.readOnly = false;
    line.disabled = stopped;
    el('desktop-send').disabled = stopped;
    if (!stopped && el('tool-window').hidden) line.focus();
    flushRedraw();
  }
};
viewport.addEventListener('click', event=>{
  const [x,y]=shellPoint(event),[left,top,width,height]=textRect;
  if (matchMedia('(pointer:fine)').matches || paletteOpen ||
      (x>=left && x<left+width && y>=top && y<top+height)) {
    el('desktop-line').focus({preventScroll:true});
  }
});
let press;
// The pointer's place on the shell, in fractions of its pixels.
function shellPlace(event,size=shown) {
  const rect=el('dawn-desktop').getBoundingClientRect();
  return surfacePoint(event,rect,size.width,size.height);
}
function shellPoint(event,size) {
  return shellPlace(event,size).map(Math.floor);
}
// ResizeObserver can arrive after a new press at the new size. Only
// invalidate a gesture if the layout actually changed under the button.
function pressResized() {
  if (!press) return false;
  return !sameSurface(viewportSize(),press.size) || uiScale!==press.scale;
}
// The desktop has stood for a moment: what its start did without can come
// now, unless the visitor asked their browser to spare data.
let desktopSince=0;
const desktopSettled=()=>desktopSince>0 && performance.now()-desktopSince>1200 && !navigator.connection?.saveData;
function flushRedraw() {
  if (redrawPending && !desktopBusy && !desktopPainting && !stopped) {
    redrawPending=false;
    redrawDesktop('desktop-redraw');
  }
}
async function redrawDesktop(op, fields = {}) {
  if (!desktopReady || stopped) return;
  if (op==='desktop-redraw' && covered) return;
  if (document.hidden || el('desktop-controls').hidden) {
    // Nothing is shown: look again later, without asking for a frame.
    scheduleFrame(500);
    return;
  }
  if (op === 'desktop-redraw' && (desktopBusy || desktopPainting)) {
    redrawPending=true; return;
  }
  desktopPainting++;
  try {
    const line=el('desktop-line');
    const caret=[...line.value.slice(0,line.selectionEnd)].length;
    const draft=line.value;
    const reply=await desktopCall(op, { draft, caret, settled:desktopSettled(), ...fields });
    if (['desktop-history','desktop-complete'].includes(op) && reply.terminal===terminal && line.value!==draft) {
      // The user kept typing while DisplayOS looked up the line.
      delete reply.draft;
      redrawPending=true;
    }
    // The rail and tab strip remain real shell controls. Let the guest
    // handle the click first, then uncover its result in the same pane.
    const leave=op==='desktop-gesture' && cityOpen();
    showDesktop(reply);
    if(leave)city?.switchView(false);
    return reply;
  } catch (e) {
    if (recovering || stopped) return;
    el('desktop-status').textContent = e.message;
    scheduleFrame(1000);
  } finally {
    desktopPainting--; flushRedraw();
  }
}
document.addEventListener('visibilitychange',()=>{ if (!document.hidden) scheduleFrame(0); });
// The page's own windows (a tool, a client's window) arrive and leave on
// the desktop like any window: DisplayOS gathers them from grains where
// they stand, in their look, and the page shows its window when the
// grains have become its surface.
const windowPlaces=new WeakMap();
function cssColor(name, over=[13,14,18]) {
  const hex=getComputedStyle(document.documentElement).getPropertyValue(name).trim().replace('#','');
  if (!/^[0-9a-f]{6}([0-9a-f]{2})?$/i.test(hex)) return over[0]<<16|over[1]<<8|over[2];
  const v=[0,2,4].map(i=>parseInt(hex.slice(i,i+2),16)), a=hex.length===8?parseInt(hex.slice(6),16)/255:1;
  const [r,g,b]=v.map((c,i)=>Math.round(c*a+over[i]*(1-a)));
  return r<<16|g<<8|b;
}
function windowPlace(element) {
  const canvas=el('dawn-desktop').getBoundingClientRect(), box=element.getBoundingClientRect();
  if (!box.width || !box.height || !canvas.width) return null;
  const sx=shown.width/canvas.width, sy=shown.height/canvas.height;
  const band=element.querySelector('.window-title, figcaption');
  const sheet=cssColor('--sheet'), rgb=[sheet>>16&255,sheet>>8&255,sheet&255];
  return { rect:[Math.round((box.left-canvas.left)*sx),Math.round((box.top-canvas.top)*sy),Math.round(box.width*sx),Math.round(box.height*sy)],
    titleHeight:Math.round((band?.getBoundingClientRect().height??0)*sy), body:sheet, band:sheet, border:cssColor('--line-strong',rgb) };
}
async function windowFx(element, enter) {
  if (!desktopReady || stopped || !desktopGpu) return;
  const place=enter?windowPlace(element):windowPlaces.get(element);
  if (!place) return;
  if (enter) { windowPlaces.set(element,place); element.classList.add('arriving'); }
  try {
    const { started, ms }=await call('desktop-window-fx',{...place,enter,width:shown.width,height:shown.height,now:elapsed()});
    if (started) {
      scheduleFrame(0);
      if (enter) await new Promise(done=>setTimeout(done,ms));
    }
  } catch { /* The window is shown without the effect. */ }
  finally { if (enter) element.classList.remove('arriving'); }
}
for (const id of ['tool-window','last-window']) {
  const element=el(id);
  let wasHidden=element.hidden;
  new MutationObserver(()=>{
    if (element.hidden===wasHidden) return;
    wasHidden=element.hidden;
    windowFx(element,!element.hidden);
  }).observe(element,{attributes:true,attributeFilter:['hidden']});
}
// The caret blinks only while the console has the keyboard.
for (const kind of ['focus','blur']) el('desktop-line').addEventListener(kind,()=>scheduleFrame(0));
el('desktop-line').addEventListener('input', ()=>redrawDesktop('desktop-redraw'));
el('desktop-line').addEventListener('selectionchange', ()=>redrawDesktop('desktop-redraw'));
viewport.addEventListener('wheel',event=>{
  if (!desktopReady || paletteOpen || event.ctrlKey || !event.deltaY) return;
  event.preventDefault();
  const rows=Math.ceil(Math.abs(event.deltaY)/(event.deltaMode===0?16*uiScale:1));
  redrawDesktop('desktop-scroll',{delta:-Math.sign(event.deltaY)*Math.min(rows,64)});
},{passive:false});
// Deliver the latest motion once per animation frame, with at most one IPC
// outstanding. DisplayOS returns only the old and new cursor rectangles.
let nextPoint, movingPointer = false;
function queuePoint(point) {
  if (!desktopReady || stopped) return;
  nextPoint = point;
  if (movingPointer) return;
  movingPointer = true;
  requestAnimationFrame(async () => {
    const [x, y] = nextPoint;
    nextPoint = null;
    try {
      const pointerReply = await call('desktop-pointer', { x, y, width:shown.width, height:shown.height, overlay:desktopGpu.overlay });
      const { patches,hoverChanged } = pointerReply;
      const { art } = pointerReply;
      for (const patch of patches) paintPointer(patch);
      if (patches.length) presented++;
      loadCursor(shown.density,art);
      if (hoverChanged) redrawDesktop('desktop-redraw');
    } catch (e) {
      el('dawn-desktop').classList.remove('interactive');
      el('desktop-status').textContent = e.message;
    } finally {
      movingPointer = false;
      if (nextPoint) queuePoint(nextPoint);
    }
  });
}
// A device that draws the pointer itself moves it at once, to the device
// pixel; what it touches follows with the next answer from DisplayOS.
function showPointer(e) {
  if (!desktopGpu?.overlay) return;
  const visible=e && e.pointerType!=='touch' && desktopReady && !stopped;
  desktopGpu.cursor(visible?shellPlace(e).map(v=>Math.round(v*shown.density)/shown.density):null);
}
function trackPointer(e) {
  if (!e.isPrimary) return;
  showPointer(e);
  queuePoint(shellPoint(e));
}
viewport.onpointermove = trackPointer;
viewport.onpointerleave = e => { if (e.isPrimary) { showPointer(null); queuePoint([-1, -1]); } };
viewport.onpointerdown = (e) => {
  desktopGpu?.stop();
  if (!desktopReady || !e.isPrimary || e.button !== 0) return;
  trackPointer(e);
  // Cursor patches address the last displayed pixels. Gesture requests
  // address the layout sent to the worker with the new device state.
  const size=viewportSize();
  press = {
    id: e.pointerId,
    point: shellPoint(e,size),
    size,scale:uiScale,
    generation: desktopGeneration
  };
  viewport.setPointerCapture(e.pointerId);
  // The part under the button shows as pressed and sends a wave through its dots.
  redrawDesktop('desktop-press', { x: press.point[0], y: press.point[1] });
};
viewport.onpointercancel = e => {
  if (!e.isPrimary) return;
  press = null;
  showPointer(null);
  queuePoint([-1, -1]);
  redrawDesktop('desktop-press', { x: -1, y: -1 });
};
viewport.onlostpointercapture = e => {
  if (press?.id !== e.pointerId) return;
  press = null;
  // The button never came up over the desktop: nothing stays pressed.
  redrawDesktop('desktop-press', { x: -1, y: -1 });
};
viewport.onpointerup = (e) => {
  if (press?.id !== e.pointerId) return;
  if (pressResized()) {
    viewport.onpointercancel(e);
    return;
  }
  const { generation } = press;
  const [x0, y0] = press.point,
    [x1, y1] = shellPoint(e,press.size);
  press = null;
  queuePoint(e.pointerType === 'touch' ? [-1, -1] : shellPoint(e));
  redrawDesktop('desktop-gesture', { generation, x0, y0, x1, y1 });
};
const motionPreference=matchMedia('(prefers-reduced-motion: reduce)');
motionPreference.addEventListener('change',()=>{ if(motionPreference.matches) desktopGpu?.stop(); });
const resize = new ResizeObserver(()=>{
  viewportSize();
  if (desktopReady) redrawDesktop('desktop-resize');
  if (pressResized()) {
    press=null;
    redrawDesktop('desktop-press',{x:-1,y:-1});
  }
});
resize.observe(viewport);
// A move to another display, or a zoom, changes how many device pixels a CSS pixel has.
watchDensity(window,()=>{ if (desktopReady) redrawDesktop('desktop-resize'); });
addEventListener('pagehide', () => { clearTimeout(frameTimer); cancelAnimationFrame(frameRequest); resize.disconnect(); }, { once: true });

const paletteKeys = {Escape:27,Enter:13,Backspace:8,ArrowUp:0x110000,ArrowDown:0x110001};
addEventListener('keydown',event=>{
  if (!desktopReady || stopped || cityOpen() || el('desktop-controls').inert || !el('tool-window').hidden || el('tools').open) return;
  desktopGpu.stop();
  const toggle=(event.ctrlKey || event.metaKey) && event.key.toLowerCase()==='p';
  if (!toggle && !paletteOpen) {
    if (event.isComposing || event.altKey || event.metaKey || event.shiftKey ||
        event.target !== el('desktop-line') || desktopBusy) return;
    if (event.ctrlKey && event.key.toLowerCase()==='c' && commandJobs.has(activeTicket)) {
      event.preventDefault();
      commandJobs.get(activeTicket).abort();
    } else if (!event.ctrlKey && (event.key==='ArrowUp' || event.key==='ArrowDown' ||
        // In an empty line Tab goes on to the next control.
        (event.key==='Tab' && event.target.value.trim()))) {
      event.preventDefault();
      const [op,fields]=event.key==='Tab'?['desktop-complete']:['desktop-history',{direction:event.key==='ArrowUp'?1:-1}];
      paletteKeysDone=paletteKeysDone.then(async()=>{
        desktopBusy=true;
        try { await redrawDesktop(op,fields); }
        finally { desktopBusy=false;flushRedraw(); }
      });
    }
    return;
  }
  if (event.isComposing || event.altKey || (!toggle && (event.ctrlKey || event.metaKey))) return;
  const key=toggle?0:paletteKeys[event.key]??([...event.key].length===1?event.key.codePointAt(0):undefined);
  if (key===undefined) return;
  event.preventDefault();
  if (toggle) paletteOpen=!paletteOpen;
  queuedKeys++;
  paletteKeysDone=paletteKeysDone.then(async()=>{
    const reply=await redrawDesktop('desktop-key',{key});
    if (--queuedKeys===0 && reply) paletteOpen=reply.paletteOpen;
  });
},true);
async function boot() {
  const deviceReady=openDesktopDevice(el('dawn-desktop'),()=>{presented++;},
    seconds=>call('desktop-boot-sample',{seconds}).then(r=>r.pixels),
    ()=>{if(!stopped) call('desktop-boot-release').catch(e=>{el('desktop-status').textContent=e.message;});},
    ()=>{blank=true;cursorDensity=0;redrawDesktop('desktop-resize');}).then(device=>{
      if (stopped) { device.stop(); return; }
      desktopGpu=device;
      if(device.motion) startup[4]=elapsed();
      return device;
    });
  const recovery = recoveryBoot;
  if (recovery) {
    const normal = el('boot-choice');
    normal.textContent = '通常の Dawn に戻る';
    normal.href = './#dawn';
    normal.hidden = false;
  }
  // A failed device still interrupts module loading. A slow one need not
  // delay StorageOS or the DisplayOS worker's attachment.
  const loaded = await Promise.race([bootModules, deviceReady.then(() => bootModules)]);
  const { manifest, display: d, storage: s, diagnostics, network: net, policy,
    firstWindowModule, kernel, supervisor } = loaded;
  if (loaded.continuity) {
    loaded.workStatus = () => {
      const session = observed.snapshot();
      return {
        ...inputs, queued, dirty, converting:composing || kana.active(), revision,
        requests:session.sent, responses:session.replies, canUpdate:writable && !stopped,
        writeUnconfirmed:unconfirmedWrite !== null, writeStatus:unconfirmedWrite?.reason ?? null,
        downloadUnconfirmed:!checkDownload.hidden
      };
    };
    const {mountRuntimeMonitor} = loaded.compiler
      ? await import('./compiler/panel.mjs') : await import('./runtime-monitor.mjs');
    if (stopped) return;
    runtimePanel = mountRuntimeMonitor(loaded);
  }
  observed.start(kernel.boot);
  if (manifest.linux_userland===false) setLinuxUserland(false);
  if (stopped) return;
  const created = [];
  const readBootRecord = () => {
    const length = supervisor.boot_record() >>> 0;
    return length
      ? JSON.parse(new TextDecoder().decode(new Uint8Array(supervisor.memory.buffer, supervisor.boot_record_input(), length)))
      : {schema:'kagiroi.boot_record.v1', steps:[], failed_stage:null, operable:false};
  };
  let pageRecord = {halted:null, reclaimed:null}, lastRecovery;
  bootReport = (halted, reclaimed) => {
    const record = readBootRecord();
    // A stop is entered once; later writes keep it.
    if (halted !== undefined && !pageRecord.halted) pageRecord = {halted, reclaimed: reclaimed ?? null};
    record.page = {
      generation: new URL('./', import.meta.url).pathname.split('/').at(-2), kernel_boot: kernel.boot,
      mode: recovery ? 'recovery' : 'normal', workers_created: [...created], workers_live: serviceWorkers.size,
      ...pageRecord, service_recovery:lastRecovery,
      display_recovery:lastRecovery?.mask & 6 ? lastRecovery : undefined
    };
    el('boot-record').textContent = JSON.stringify(record);
  };
  // A failed boot and a failure during replacement are terminal. Once
  // booted, the supervisor can replace any supported set of services.
  let startAborted = null;
  function startWorker(name, domain) {
    serviceDomains.add(domain);
    const worker = new Worker('./'+name+'.mjs', {type:'module'});
    serviceWorkers.add(worker); created.push(name);
    const link = { domain, supervisor };
    serviceLinks.set(worker, link);
    worker.onerror = ev => {
      if (!serviceWorkers.has(worker)) return;
      const text = ev.message || 'サービスが停止しました。';
      if ((worker === display || worker === storage) && restartServices && (!recovering || probing) && !stopped) {
        ev.preventDefault();
        const failed=worker === display ? 6 : 1;
        if (probing) probing |= failed;
        else void restartServices(failed,'worker-error');
        return;
      }
      startAborted ? startAborted(Error(text)) : halt(text);
    };
    worker.onmessage = ({data}) => {
      if (!domain.permits(2)) return;
      if (worker === display && data.storageTimeout && restartServices && !recovering && !stopped) {
        void restartServices(1,'storage-timeout');
        return;
      }
      const pending = waiting.get(data.id);
      if (pending?.link !== link || !supervisor.consume_reply(domain.pid, data.id, false)) return;
      waiting.delete(data.id);
      clearTimeout(pending.deadline);
      if (unconfirmedWrite?.ticket === data.id) {
        // Only a validated commit or a known pre-commit rejection permits
        // another write. A missing reply is not proof the write failed.
        if ((data.error && data.rejectedBeforeCommit === true) ||
            (!data.error && data.revision === pending.expectedRevision && data.writable === true &&
             typeof data.state?.note === 'string' && (pending.op === 'documents'
               ? confirmsChange(pending.expectation,data)
               : pending.op === 'restore' || (data.entry?.id === entry?.id && data.state.note === pending.note)))) {
          unconfirmedWrite = null;
        } else {
          unconfirmedWrite.reason = 'receipt_unverified';
          data.error = uncertain;
        }
      }
      observed.event(pending.op,Boolean(data.error));
      if (pending.depth) data.dispatchDepth=pending.depth;
      pendingResults.shift()?.send();
      data.error ? pending.reject(new Error(data.error)) : pending.resolve(data);
    };
    return worker;
  }
  // Non-secret provenance, never a substitute for the actual writer lock.
  const writerId=crypto.randomUUID();
  const {port1, port2} = new MessageChannel();
  const domains=new Map();
  let opened, mounted=false, diag=null, socketDomain=null, networkDomain=null;
  let listening=false, mapped=false, bootComplete=false, booting=false, probe=null, wayland=null;
  // How each service of the boot topology is brought up here. Which one is
  // started, when, and with which unit is OrchestratorOS's request; a
  // creator only does it and resolves when the service has answered.
  const creators = {
    async storage(domain) {
      storage = startWorker('storage', domain);
      await call('init', {module:s,port:port2,writerId,variant:loaded.services?.storage}, [port2], storage);
      startup[5]=elapsed();
    },
    async 'display.core'(domain) {
      display = startWorker('display', domain);
      await Promise.all([
        call('attach', {module:d,outline:manifest.outline,port:port1,variant:loaded.services?.display}, [port1]),
        deviceReady
      ]);
      if (stopped) return;
      startup[0]=elapsed();
      // The boot table runs while the remaining services start: its clock
      // counts and each step is marked as it is reached.
      const bootTable=()=>call('desktop-boot-table',{...deviceState(),startup,now:elapsed()});
      presentFrame(await bootTable());
      if(stopped) return;
      startup[1]=elapsed();
      viewport.dataset.phase='boot';
      booting=!motionPreference.matches;
      (async()=>{
        while (booting && !stopped) {
          await new Promise(requestAnimationFrame);
          if (!booting || stopped) break;
          const frame=await bootTable();
          if (booting && !stopped) presentFrame(frame);
        }
      })().catch(()=>{});
      el('desktop-status').classList.add('sr-only');
    },
    // The interactive display is the same worker, opened on the workspace.
    async 'display.interactive'(domain) {
      serviceDomains.add(domain);
      opened = await call('init', {deferNote:!['#notes','#native'].includes(location.hash)});
      connectParts(fields=>call('desktop-comparison',fields));
      startup[2]=startup[3]=elapsed();
      mounted = Boolean(supervisor.storage_mounted());
      if(!mounted) throw Error('StorageOS のマウントを確認できません。');
    },
    async diagnostics(domain) {
      serviceDomains.add(domain);
      diag=await WebAssembly.instantiate(diagnostics);
    },
    // The session is started when its first client has opened the socket.
    'wayland.session'(domain) {
      socketDomain=domain;serviceDomains.add(domain);
      return new Promise((resolve, reject) => {
        desktopRuntime = () => ({
          uptime:elapsed(), phase: supervisor.desktop_phase(),
          mounted: mounted && serviceLinks.get(storage).domain.permits(2),
          listener: listening && socketDomain.permits(2),
          domains: kernel.domainCount(), inputs: Number('onkeydown' in viewport)+Number('PointerEvent' in window), fps: sampleFps(), window: currentWindowKind()
        });
        const present=presenter(el('wayland-frame'),desktopGpu.windowFrames);
        wayland={
          module:d,permits:()=>socketDomain.permits(2),
          opened(){if(!listening){listening=true;resolve();}},
          present(frame, pid){
            if(!listening)throw Error('Wayland の接続が無効です。');
            present(frame); windowPresented(frame, pid); presented++;
            if(!mapped){if(!bootComplete && !supervisor.wayland_window_mapped())throw Error('ウィンドウの起動応答が無効です。');mapped=true;}
          }
        };
        nativeApps = nativeConsole(kernel, manifest.programs, text => {
          const output = el('native-output'); output.append(document.createTextNode(text)); output.scrollTop=output.scrollHeight;
        }, (text, running) => {
          el('native-status').textContent=text; el('native-run').disabled=running || stopped || !bootComplete || recovering;
          el('native-stop').disabled=!running || !bootComplete || recovering; el('native-program').disabled=running || stopped || !bootComplete || recovering;
        }, (pid, started) => {
          if (!started) nativeWindowClosed(pid);
          // DiagnosticsOS records the transitions once it has started.
          if (!diag) return;
          const service=diag.exports;
          const ptr=service.app_transition(BigInt(Date.now()),pid,Number(started));
          const bytes=new Uint8Array(service.memory.buffer,ptr,service.record_size());
          el('native-trace').textContent=new TextDecoder().decode(bytes);
        },wayland,{
          module:net, policy, permits:()=>bootComplete && networkDomain?.permits(2),
          reserve:setNativeEndpoint,
          status(ready,name,port,pid){
            if(!ready) setNativeEndpoint(0,pid);
            const form=el('native-datagram');
            form.hidden=!ready;
            el('background-native').hidden = !ready;
            el('stop-resident').hidden = true;
            el('resident-name').textContent = '';
            if(ready){
              el('datagram-destination').textContent='127.0.0.1:'+port;
              el('datagram-input').value=name==='codex_app_server'?'health':'Kagiroi';
              el('datagram-response').textContent='';
            }
          }
        }, appLauncher(supervisor,loaded.writeInput), {name:firstWindowClient, module:firstWindowModule});
        el('background-native').onclick = () => {
          if (!nativeApps.backgroundNetwork()) return;
          el('resident-name').textContent = el('native-program').value + ' がバックグラウンドで動作中';
          el('background-native').hidden = true;
          el('stop-resident').hidden = false;
        };
        el('stop-resident').onclick = () => nativeApps.stopNetwork();
        el('native-datagram').onsubmit=async e=>{
          e.preventDefault();
          const button=el('datagram-send');
          if (button.disabled || e.currentTarget.hidden) return;
          button.disabled=true;
          try {
            observed.network();
            const reply=await nativeApps.send(new TextEncoder().encode(el('datagram-input').value));
            observed.received();
            el('datagram-response').textContent=new TextDecoder().decode(reply);
          } catch(error){el('datagram-response').textContent=error.message;}
          finally {button.disabled=false;runtimePanel?.update();}
        };
        // Its first client: a window of its own, mapped and closed again.
        probe=nativeApps.start(firstWindowClient).then(code=>{
          if(code!==0 || !mapped)throw Error('Wayland ウィンドウを起動できません。終了コード '+code);
        });
        probe.catch(reject);
      });
    },
    async network(domain) {
      networkDomain=domain;serviceDomains.add(domain);
      await startNetwork(net,()=>networkDomain.permits(2) && socketDomain.permits(2),d,wayland.present,(bytes,port,pid)=>nativeApps.send(bytes,port,pid));
    }
  };
  // OrchestratorOS asks for one service at a time, with the unit the kernel
  // issued for it. The page creates what was asked for and answers whether
  // it started; it decides neither the order nor the rights.
  for (;;) {
    const id = supervisor.start_next() >>> 0;
    if (!id) {
      if (supervisor.boot_failed()) throw Error(readBootRecord().failed_stage + ' の実行単位を用意できません。');
      if (supervisor.boot_operable()) break;
      throw Error('OrchestratorOS が次に起動するサービスを選べません。');
    }
    const name = new TextDecoder().decode(new Uint8Array(supervisor.memory.buffer, supervisor.app_name_input(), supervisor.start_name()));
    try {
      if (!Object.hasOwn(creators, name)) throw Error('このページでは起動できないサービスです。');
      const domain=kernel.adopt(supervisor.start_unit(id) >>> 0);
      domains.set(id,domain);
      await Promise.race([
        creators[name](domain),
        new Promise((_, reject) => { startAborted = reject; })
      ]);
    } catch (error) {
      startAborted = null;
      supervisor.start_report(id, false);
      throw Error(name + ' を起動できません: ' + error.message);
    }
    startAborted = null;
    if (stopped) return;
    if (!supervisor.start_report(id, true)) throw Error('OrchestratorOS が ' + name + ' の起動応答を受理できません。');
    observed.service(name);
    // The session's first window is mapped and closed before what depends on
    // it. The session has answered its start by now, so a window that does
    // not complete is a stage of its own, which OrchestratorOS records when
    // it is told how the first client ended.
    if (name === 'wayland.session') {
      try { await probe; } catch (error) {
        throw Error((readBootRecord()?.failed_stage ?? name) + ' を完了できません: ' + error.message);
      }
      if (stopped) return;
    }
  }
  bootComplete=true;
  if (loaded.services) {
    // Keep the existing domain and single-use supervisor reply for each
    // exchange. The request can select only a module delivered at boot.
    loaded.handoffService = async (name, action, generation) => {
      if (name !== 'display' && name !== 'storage') throw Error('未対応のサービスです。');
      const worker = name === 'display' ? display : storage;
      const reply = await call('runtime-handoff', {action,generation}, [], worker);
      if (reply.exchange?.generation !== generation+1 || reply.exchange.action !== action)
        throw Error('サービスの交代を確認できません。');
      return {...reply.exchange, name, pid:serviceLinks.get(worker).domain.pid};
    };
  }
  bootReport();
  startup[6]=elapsed();
  setDesktopReady(true);
  if (loaded.compiler) runtimePanel.start();
  el('native-output').replaceChildren();
  for (const name of Object.keys(manifest.programs)) el('native-program').add(new Option(name,name));
  el('native-program').value = 'hello_world';
  el('native-program').disabled=false; el('native-run').disabled=false;
  el('native-status').textContent='実行待ち';
  programs(el('native-file'),el('open-filter'),notebook,status);
  el('native-form').onsubmit = e => {
    e.preventDefault();
    if (recovering || stopped) return;
    el('native-output').replaceChildren(); nativeApps.start(el('native-program').value);
  };
  el('native-stop').onclick=()=>nativeApps.stop();
  addEventListener('pagehide',()=>nativeApps.stopAll(),{once:true});
  show(opened,true);
  if (opened.recovery?.selection) {
    const {start,end,direction}=opened.recovery.selection;
    note.setSelectionRange(start,end,direction);
    if (state.task) el('request').value=state.task.request;
    dirty=true;
    protectedKey=JSON.stringify(draftFields());
    draftStatus('restored','下書きはこの端末にあります。「停止」で削除します。',opened.recovery.sequence);
    if (location.hash==='#notes') note.focus({preventScroll:true});
    controls();
  } else if (entry?.caret) note.setSelectionRange(entry.caret,entry.caret);
  if (opened.noteDeferred) {
    // Route the first preview through the edit queue so typing during
    // a tab change cannot be overwritten by the initial note.
    const reveal = () => {
      if (!['#notes','#native'].includes(location.hash) || stopped) return;
      removeEventListener('hashchange', reveal);
      drawEdit();
    };
    addEventListener('hashchange', reveal);
    reveal();
  }
  const animate=!motionPreference.matches;
  booting=false;
  const desktop=await desktopCall('desktop-open', {gpuMotion:desktopGpu.motion && animate,cpuMotion:!desktopGpu.motion && animate});
  if(stopped)return;
  desktopReady=true; showDesktop(desktop); viewport.dataset.phase='desktop';
  desktopSince=performance.now();
  el('desktop-status').classList.remove('sr-only');
  el('dawn-desktop').classList.add('interactive');
  el('desktop-line').disabled=false;el('desktop-send').disabled=false;
  el('desktop-status').textContent='';
  // The local dual-runtime experiment requires both peers to remain
  // operable at every call. It cannot participate in a partial boot.
  if (!loaded.continuity) {
    // The boot id is also the bit index + 1. OrchestratorOS closes the
    // request over shared workers and chooses the order of replacements.
    const selector=el('service-choice'), form=selector.querySelector('form');
    const selection=()=>Array.from(form.querySelectorAll('input:checked'))
      .reduce((mask,item)=>mask | (1 << (Number(item.value)-1)),0);
    const preview=()=>{
      const mask=supervisor.recovery_plan(selection());
      const button=form.querySelector('button[type=submit]');
      button.disabled=!mask;
      button.textContent=mask ? Array.from(domains.keys()).filter(id=>mask & (1<<(id-1))).length+' 件を再起動' : '再起動';
      // Show the closed set, not only what was pressed: a part that shares a
      // worker with a chosen one is replaced with it.
      let along=false;
      for (const item of form.querySelectorAll('input')) {
        const replaced=Boolean(mask & (1<<(Number(item.value)-1)));
        const tile=item.closest('label');
        tile.dataset.fate=item.checked?'chosen':replaced?'along':'';
        tile.querySelector('em').textContent=item.checked?'入れ替える':replaced?'一緒に入れ替わる':'そのまま';
        along ||= replaced && !item.checked;
      }
      el('service-along').hidden=!along;
      const lost=[mask & 6 && '端末の表示履歴',mask && '選んだ部分の一時的な情報'].filter(Boolean);
      el('service-lost').textContent=lost.join('、');
      form.querySelector('.lost').hidden=!lost.length;
    };
    form.onchange=preview;
    form.querySelector('button[type=button]').onclick=()=>selector.close();
    form.onsubmit=e=>{
      e.preventDefault();
      selector.close();
      if (!el('restart-services').disabled) void restartServices(selection(),'manual');
    };
    el('restart-services').onclick=()=>{form.reset();preview();selector.showModal();};
    el('restart-display').onclick=()=>restartServices(6,'manual');
    restartServices = async (requested,reason) => {
      if (stopped || recovering) return;
      const refuse=text=>{if (reason==='manual') status.textContent=text; else halt(text);};
      if (desktopBusy || commandJobs.size || activeTicket || pendingResults.length || queuedKeys ||
          [...waiting.values()].some(p=>p.op==='desktop-gesture' || p.op==='desktop-key'))
        return refuse('端末の処理が終わるまで再起動できません。');
      // A silent exit can affect both workers. Resolve the failure set
      // before retiring either endpoint, without probing by writing.
      if (reason!=='manual') {
        probing=requested;
        recovering=true;
        desktopReady=false;
        controls();
        try {
          const peer=requested===1 ? display : storage;
          const response=await call('probe',{},[],peer);
          requested=response.alive===true ? probing : 7;
        } catch (error) {
          return halt(error.message);
        } finally {
          probing=0;
          recovering=false;
        }
        if (stopped) return;
      }
      // A server that goes away with an outstanding write also invalidates
      // the client waiting for that result. Never replay the request.
      const blockedClient=(requested & 1) && (busy || unconfirmedWrite);
      const mask=supervisor.recovery_plan(requested | (blockedClient ? 6 : 0));
      const hasStorage=Boolean(mask & 1), hasDisplay=Boolean(mask & 6);
      const hasSession=Boolean(mask & 8), hasNetwork=Boolean(mask & 32);
      const pauseClients=hasSession || hasNetwork;
      const ids=[...domains.keys()].sort((a,b)=>a-b);
      const selected=ids.filter(id=>mask & (1<<(id-1)));
      if (!selected.length) return refuse('サービスの復旧範囲を確認できません。');
      if (pauseClients && (!networkIdle() || !nativeApps.idle()))
        return refuse('通信やウィンドウを使っているアプリと端末を終了してください。');
      const before=ids.map(id=>domains.get(id).pid);
      const record = lastRecovery = {
        sequence:(lastRecovery?.sequence ?? 0)+1, reason, phase:'restarting',
        requested,mask,before,after:[...before],old:before.slice(1,3),storage:before[0],cancelled:0
      };
      recovering=true;
      editorEpoch++;
      desktopReady=false;
      clearTimeout(frameTimer);
      cancelAnimationFrame(frameRequest);
      desktopGpu.stop();
      selector.close();
      controls();
      status.textContent='編集中のメモを保持して再起動しています…';
      const deadline=setTimeout(()=>halt('サービスの再起動が時間内に完了しませんでした。'),15000);
      try {
        if (pauseClients) {
          el('native-run').disabled=el('native-program').disabled=true;
          suspendNetwork(hasNetwork);
        }
        if (hasSession) listening=mapped=false;
        if (mask & 16) diag=null;
        if (hasStorage) mounted=false;
        for (const worker of [hasDisplay && display,hasStorage && storage]) {
          if (!worker) continue;
          worker.terminate();
          serviceWorkers.delete(worker);
          const old=serviceLinks.get(worker);
          for (const [id,p] of waiting) {
            if (p.link !== old) continue;
            if (!supervisor.consume_reply(old.domain.pid,id,true)) throw Error('古い応答を取り消せません。');
            clearTimeout(p.deadline);
            waiting.delete(id);
            record.cancelled++;
            if (unconfirmedWrite?.ticket === id) unconfirmedWrite.reason='reply_missing';
            p.reject(Error(unconfirmedWrite?.ticket === id ? uncertain : 'サービスを再起動しています。'));
          }
        }
        for (const id of selected) {
          const unit=domains.get(id);
          if (!unit.retire() || unit.permits(2)) throw Error('古い権限を回収できません。');
          serviceDomains.delete(unit);
        }
        if (!supervisor.recovery_begin(mask,before[selected[0]-1])) throw Error('復旧を開始できません。');
        bootReport();
        const channel=(hasStorage || hasDisplay) && new MessageChannel();
        const snapshot=()=>({
          ...state,...draft(),
          // Oversize input stays in the textarea and cannot be saved.
          note:bytes(note.value)>MAX_NOTE_BYTES ? state.note : note.value
        });
        const documentId=entry.id;
        let next=display, first=0, sent=-1, reply, frame;
        const restore=async (op,fields={},transfer=[])=>{
          const resume={id:documentId,base:revision,draft:snapshot(),unconfirmedSave:unconfirmedWrite?.op==='save'};
          sent=documentEdit;
          reply=await call(op,{resume,...fields},transfer,next);
          if (reply.entry?.id!==documentId || reply.writable!==writable ||
              !(reply.revision===resume.base || (resume.unconfirmedSave && reply.revision===resume.base+1)) ||
              !sameState(reply.state,resume.draft)) throw Error('復旧したメモが一致しません。');
          mounted=true;
        };
        const remaining=new Set(selected);
        while (remaining.size) {
          const ticket=supervisor.recovery_next();
          const id=Number(ticket>>32n), pid=Number(ticket & 0xffffffffn);
          if (!remaining.delete(id) || !pid || pid===before[id-1]) throw Error('復旧する実行単位を確認できません。');
          first ||= pid;
          const unit=kernel.adopt(pid);
          domains.set(id,unit);
          serviceDomains.add(unit);
          switch (id) {
            case 1:
              storage=startWorker('storage',unit);
              await call('init',{module:s,port:channel.port2,readerOnly:!writable,resumeWriter:writable,
                writerId,initialHead:opened.fingerprint},[channel.port2],storage);
              if (!hasDisplay) await restore('rebind-storage',{port:channel.port1},[channel.port1]);
              break;
            case 2:
              next=startWorker('display',unit);
              if (!hasStorage) await call('rebind-display',{port:channel.port2},[channel.port2],storage);
              await call('attach',{module:d,outline:manifest.outline,port:channel.port1},[channel.port1],next);
              break;
            case 3:
              await restore('init');
              blank=true;
              frame=await desktopCall('desktop-open',{gpuMotion:desktopGpu.motion && animate,cpuMotion:!desktopGpu.motion && animate},next);
              break;
            case 4:
              socketDomain=unit;
              if (await nativeApps.start(firstWindowClient)!==0 || !listening || !mapped)
                throw Error('Wayland の新しい接続を確認できません。');
              break;
            case 5: await creators.diagnostics(unit); break;
            case 6: await creators.network(unit); break;
            default: throw Error('未対応のサービスです。');
          }
          if (stopped || !supervisor.recovery_accept(id,pid)) throw Error('再起動の応答が無効です。対象 '+id);
          record.after[id-1]=pid;
        }
        // Compare at publication, including edits made while verifying a
        // previous snapshot. No await may separate the last test and commit.
        const restoredRevision=reply?.revision ?? revision;
        while (sent!==documentEdit) {
          const latest=snapshot();
          sent=documentEdit;
          reply=await call('edit',{...latest,seen:0},[],next);
          if (!sameState(reply.state,latest) || reply.entry?.id!==documentId ||
              reply.revision!==restoredRevision || reply.writable!==writable)
            throw Error('復旧中の入力が一致しません。');
        }
        if (!sameState(reply.state,snapshot())) throw Error('最新の入力が一致しません。');
        if (stopped || !supervisor.recovery_commit(first) || !supervisor.boot_operable())
          throw Error('新しいサービスを登録できません。');
        display=next;
        show(reply,false);
        desktopReady=true;
        if (frame) showDesktop(frame); else scheduleFrame(0);
        record.current=record.after.slice(1,3);
        record.storage=record.after[0];
        record.text=bytes(note.value)>MAX_NOTE_BYTES ? 'editor-only' : 'verified';
        record.edit=documentEdit;
        record.phase='ready';
        recovering=false;
        if (pauseClients) setDesktopReady(true);
        el('native-run').disabled=el('native-program').disabled=nativeApps.running();
        el('native-stop').disabled=!nativeApps.running();
        status.textContent=unconfirmedWrite ? uncertain :
          record.text==='editor-only' ? '6 KiB を超えた全文は入力欄だけに保持しています。テキストで保存できます。' :
          (mask===6 ? '表示' : selected.length+' 件のサービス')+'を再起動しました。'+(dirty?'未保存の変更があります。':'');
        if (reason==='manual' && location.hash==='#notes') note.focus({preventScroll:true});
      } catch (error) {
        record.phase='failed';
        if (!stopped) halt('サービスの再起動に失敗しました。'+error.message);
      } finally {
        clearTimeout(deadline);
        recovering=false;
        controls();
        bootReport();
        // A new draft belongs to the resumed session. Issue its ticket
        // only after the supervisor has published the completed restart.
        if (dirty) void protectDraft();
      }
    };
    controls();
  }
  const size=viewportSize();
  if (!sameSurface(desktop,size)) redrawDesktop('desktop-resize');
  if(!cityOpen() && el('tool-window').hidden && matchMedia('(pointer:fine)').matches)el('desktop-line').focus();
  const launchedAt=performance.now();
  const runtime={
    usage,manifest, module:d, observed, recovery, boot:kernel.boot, cityVisibility, notebook,
    motionAllowed:()=>spatialMotion,
    canEnterCity:()=>desktopReady && !stopped && !paletteOpen && !queuedKeys &&
      !el('desktop-line').disabled && el('tool-window').hidden && !el('tools').open,
    calculations:runtimePanel?.calculations,
    writable:()=>writable && !stopped && !recovery,
    unsaved:()=>atRisk() || city?.rescuePending() || !checkDownload.hidden || busy || queued>0 || commandJobs.size>0 ||
      Boolean(el('desktop-line').value) || !el('native-stop').disabled || !el('linux-stop').disabled ||
      !el('stop-resident').hidden,
    async install(plan,arm=false) {
      if (!runtime.writable()) throw Error('通常起動の編集タブを使ってください。');
      await editTail;
      const vote=await call('note-switch',{plan,arm});
      if (vote.armed!==arm || (!arm && vote.active!==plan)) throw Error('切替を確認できません。');
      if (arm) monitor.arm(); else monitor.stop();
      return vote;
    }
  };
  try {
    const build=new URL('.',import.meta.url).pathname.split('/').at(-2);
    usage.start(build,kernel.boot,launchedAt,kernel.linearBytes(),supervisor.memory.buffer.byteLength);
    city=mountCity(runtime);
    controls();
    el('city-link').hidden=false;
    if ((!location.hash || location.hash==='#dawn') && !location.search && !document.hidden &&
        window.top===window && !runtime.unsaved() && !el('tools').open && el('tool-window').hidden)
      usage.welcome();
  } catch (error) { el('desktop-status').textContent='街を開けません。'+error.message; }
  status.textContent = opened.recovery?.blocked ? '復旧記録を確認できません。保存版を読み取り専用で開きました。' :
    opened.recovery?.selection ? '未保存の下書きを復元しました。続けて編集できます。' :
    !writable ? '別のタブで編集中 · 読み取り専用' : opened.revision ? `第 ${opened.revision} 版を開きました。` : '新しいメモ';
}
controls();
boot().catch(err => halt(err.message));
