import { loadFace, applyFace } from './city/outline.mjs';
import { exchangeRenderer } from './city/exchange.mjs';
import { createTask, exportProject, importProject, validate } from './workspace.mjs';
import { sameState } from './documents.mjs';
import { uhdWidth, uhdHeight } from './spatial/viewport.mjs';

const encoder = new TextEncoder();
let api, exchangeService, port, state, revision, writable, canRestore, renderer, entry;
let next = 0, lastWorkspaceTicket = 0n;
const waiting = new Map();
function bindStorage(endpoint) {
  port?.close();
  port=endpoint;
  endpoint.onmessage=({data:reply})=>{
    if (endpoint!==port) return;
    if (reply.fatal) {
      for (const {resume} of waiting.values()) resume({error:reply.fatal});
      waiting.clear();
    } else {
      waiting.get(reply.id)?.resume(reply);
      waiting.delete(reply.id);
    }
  };
}
function storage(op,fields={}) {
  const id = ++next;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => { waiting.delete(id); self.postMessage({storageTimeout:true}); reject(new Error('保存サービスの応答がありません。開き直して保存版を確認してください。')); }, 10000);
    waiting.set(id, {op, resume(reply) {
      clearTimeout(timer);
      if (!reply.error) resolve(reply);
      else reject(Object.assign(Error(reply.error), {rejectedBeforeCommit:reply.rejectedBeforeCommit}));
    }});
    port.postMessage({ id, op, state, revision, ...fields });
  });
}
async function exchange(op,fields={}) {
  const saved = await storage(op,fields);
  // Naming and filing do not commit the editor's unsaved contents.
  if (op !== 'documents' || ['create','switch','protect-restore'].includes(fields.action.kind))
    state = validate(saved.state);
  ({ revision, writable, canRestore, document:entry } = saved);
  return op === 'open' ? saved : saved.shelf;
}
const decoder = new TextDecoder();
let frameUs = 0, width = uhdWidth, height = uhdHeight, density = 1, outline;
let outlineRequest, outlineState='idle';
function loadOutlineIfNeeded() {
  return api.ui_outline_needed() && loadOutline();
}
function loadOutline() {
  if (!outlineRequest) {
    outlineState='loading';
    outlineRequest=installOutline().then(()=>{outlineState='ready';return true;},
      ()=>{outlineState='fallback';return false;});
  }
  return outlineRequest;
}
async function installOutline() {
  const bytes=await loadFace(outline);
  applyFace(api,bytes);
  return true;
}
async function prepareExchange() {
  if (!await loadOutline()) throw Error('日本語フォントの検証後に切り替えてください。');
  return loadFace(outline);
}
const guestText = (ptr, len) => decoder.decode(new Uint8Array(api.memory.buffer,ptr,len));
// The look the desktop is drawn in, as text. Every frame carries it, so that
// a frame the page drops cannot lose a theme; it is read again on a change.
let look='', lookRevision=0;
function desktopLook() {
  const revision=api.desktop_look_revision();
  if (revision!==lookRevision) {
    look=guestText(api.desktop_look_ptr(),api.desktop_look_len());
    lookRevision=revision;
  }
  return look;
}
function desktopInput(text) {
  const bytes = encoder.encode(text);
  if (bytes.length > 8192) throw Error('入力が長すぎます。');
  new Uint8Array(api.memory.buffer, api.input_buffer(), bytes.length).set(
    bytes
  );
  return bytes.length;
}
function pointerPatch(origin) {
  if (origin < 0) return null;
  const ptr = api.desktop_pointer_patch(origin);
  if (!ptr) return null;
  return { x: origin % width, y: Math.floor(origin / width), visible: origin === api.desktop_pointer_origin(),
    pixels: new Uint8ClampedArray(api.memory.buffer, ptr, 16 * 16 * 4).slice() };
}
// A device that draws the pointer over the desktop itself needs only to
// know what the pointer touches.
function movePointer(data) {
  if (data.width !== width || data.height !== height) {
    self.postMessage({id:data.id, patches:[]});
    return;
  }
  let patches = [];
  if (!data.overlay) {
    const previous = api.desktop_pointer(data.x, data.y);
    const current = api.desktop_pointer_origin();
    if (previous !== current) patches = [pointerPatch(previous), pointerPatch(current)].filter(Boolean);
  }
  // True too while the pointer carries something: its ghost follows it.
  const hoverChanged=Boolean(api.desktop_hover(data.x,data.y));
  self.postMessage({id: data.id, patches,hoverChanged,art:api.desktop_cursor_art()}, patches.map(p => p.pixels.buffer));
}
// The guest keeps one atlas while its tiles fit. `sent` is what the frame
// numbered `serial` handed over; a device that holds that frame gets only
// the rows a tile was added to since, and none while no tile was added.
let serial = 0, sent = null;
function recordedInk(seen) {
  const count=api.desktop_ink_count();
  if (!count) return undefined;
  const atlasWidth=api.desktop_ink_atlas_width(), n=api.desktop_ink_atlas_len();
  const atlasHeight=api.desktop_ink_atlas_max_rows();
  if(count>50000 || !atlasWidth || n%atlasWidth || n>atlasWidth*atlasHeight)throw Error('シェルの描画データが不正です。');
  const now={generation:api.desktop_ink_atlas_generation(),tiles:api.desktop_ink_atlas_tiles(),
    open:api.desktop_ink_atlas_open_row(),atlasWidth};
  const rows=n/atlasWidth;
  let from=0;
  if (seen && seen===serial && sent && sent.generation===now.generation && sent.atlasWidth===atlasWidth)
    from=sent.tiles===now.tiles?rows:sent.open;
  sent=now;
  return {records:new Uint8Array(api.memory.buffer,api.desktop_ink_records(),count*64).slice(),
    atlasWidth,atlasHeight,generation:now.generation,serial:++serial,
    atlas:from<rows?{y:from,pixels:new Uint8Array(api.memory.buffer,api.desktop_ink_atlas()+from*atlasWidth*4,(rows-from)*atlasWidth*4).slice()}:undefined};
}
const inkBuffers=ink=>ink?[ink.records.buffer,...(ink.atlas?[ink.atlas.pixels.buffer]:[])]:[];
let nextTicket = 0;
const jobs = new Set();
async function desktop(data) {
  const oldTerminal = api.desktop_active_terminal();
  const matchingSurface = data.width===width && data.height===height;
  if (!matchingSurface) {
    if (!api.desktop_resize(data.width,data.height)) throw Error('この大きさの画面を確保できません。');
    width=data.width; height=data.height;
  }
  // Only a device that draws brushes shows more than one pixel to each of the shell's.
  const dense=data.gpuShell?data.density||1:1;
  if (dense!==density) {
    if (!api.desktop_density(dense)) throw Error('この画素密度では描画できません。');
    density=dense;
  }
  api.desktop_startup(...data.startup);
  if (data.op==='desktop-boot-table') {
    if (data.gpuShell && api.desktop_boot_table_commands(data.now)) {
      const ink=recordedInk(data.atlasSeen);
      self.postMessage({id:data.id,width,height,density,ink},inkBuffers(ink));
      return;
    }
    const ptr=api.desktop_boot_table(data.now);
    if (!ptr) throw Error('起動画面を確保できません。');
    const pixels=new Uint8ClampedArray(api.memory.buffer,ptr,width*height*4).slice();
    self.postMessage({id:data.id,width,height,density,pixels},[pixels.buffer]);
    return;
  }
  api.desktop_renderer(data.renderer==='webgpu'?2:data.renderer==='webgl2'?1:0);
  if (typeof data.draft === 'string' && data.terminal === oldTerminal &&
      !api.desktop_draft(desktopInput(data.draft),data.caret)) throw Error('入力が長すぎます。');
  if (data.op==='desktop-history' && data.terminal===oldTerminal)
    api.desktop_history(data.direction);
  api.desktop_linux(Boolean(data.linux));
  if (data.op==='desktop-complete' && data.terminal===oldTerminal) api.desktop_complete();
  if (data.op==='desktop-result' && jobs.has(data.ticket)) {
    if (!api.desktop_result(data.ticket,desktopInput(data.result)))
      throw Error('端末の実行結果を受理できません。');
    jobs.delete(data.ticket);
  }
  if (data.op==='desktop-scroll') api.desktop_scroll(data.delta);
  if (data.op==='desktop-press' && matchingSurface) api.desktop_press(data.x,data.y,BigInt(data.runtime.uptime));
  let command = data.op==='desktop-command' ? data.command : undefined;
  let acted = false;
  if (data.op==='desktop-gesture' && matchingSurface) {
    acted = api.desktop_gesture(data.generation,data.x0,data.y0,data.x1,data.y1);
  } else if (data.op==='desktop-key') {
    acted = api.desktop_palette_key(data.key);
  }
  if (acted && api.desktop_action_command_len())
    command=guestText(api.desktop_action_command_ptr(),api.desktop_action_command_len());
  let request, saved;
  if (command!==undefined && data.terminal!==oldTerminal)
    throw Error('端末が切り替わりました。入力を確認してください。');
  if (data.op==='desktop-open' || command!==undefined) {
    saved=await storage('config-read');
    if (!api.desktop_saved_config(desktopInput(saved.config),data.op==='desktop-open'))
      throw Error('保存した shell.conf を確認できません。');
  }
  if (command!==undefined) {
    const run = writable => api.desktop_command(desktopInput(command),writable);
    if (!run(saved.writable)) throw Error('コマンドを受理できません。');
    const len=api.desktop_pending_len();
    if (len) {
      const config=guestText(api.desktop_pending_ptr(),len);
      try { await storage('config-write',{config,expected:saved.version}); }
      catch { run(false); }
    }
    const kind=api.desktop_request_kind();
    if (kind) {
      if (nextTicket>=0xffffffff) throw Error('実行番号の上限に達しました。');
      const ticket=++nextTicket;
      const argument=guestText(api.desktop_request_ptr(),api.desktop_request_len());
      if (!api.desktop_begin(ticket,desktopInput(command))) throw Error('端末で別の処理を実行中です。');
      jobs.add(ticket);
      data.begun=ticket;
      request={kind,ticket,argument};
    } else if (!api.desktop_append(desktopInput(command))) throw Error('入力を確定できません。');
  }
  const now = performance.now();
  const args=[
    BigInt(data.runtime.uptime),
    BigInt(Math.floor(Date.now() / 1000)),
    // Commands run in a tab that only reads the notes, too: its gate is open.
    frameUs, data.runtime.phase, data.runtime.mounted, data.runtime.mounted,
    data.runtime.listener, data.runtime.domains, data.runtime.inputs, data.runtime.fps, data.runtime.window
  ];
  const boot=(data.gpuMotion || data.cpuMotion) && data.op==='desktop-open';
  // A typed line, a turn of the wheel and a tick of the clock leave the
  // sampled values as they are; everything else the visitor does shows at once.
  const viewChanged=api.desktop_spatial_visible(Boolean(data.cityVisible));
  const sample=viewChanged || !['desktop-redraw','desktop-scroll','desktop-press'].includes(data.op);
  let frame=0, ink, scene, state=0, wait=1000, moving=false, seen=data.atlasSeen, painted;
  // The stage makes every frame but the one a page without a GPU opens
  // with: its grains are painted by DisplayOS itself.
  if (data.gpuShell || !(boot && data.cpuMotion)) {
    // The grains land on the desktop recorded without the dots they become.
    if (boot && data.gpuMotion && api.desktop_boot_commands(...args)) {
      try {
        const len=api.desktop_grain_count_bytes();
        if(len<=288 || (len-288)%64 || len>288+50000*64) throw Error('粒の描画データが不正です。');
        scene={ink:recordedInk(seen),
          records:new Uint8Array(api.memory.buffer,api.desktop_grain_bytes(),len).slice(),
          palette:new Float32Array(api.memory.buffer,api.desktop_grain_palette(),9).slice()};
        seen=scene.ink.serial;
      } finally {api.desktop_release_boot();}
    }
    const blank=data.blank || Boolean(scene);
    state=api.desktop_frame(...args,(sample?1:0)|(data.lively?2:0)|(data.focused?4:0)|(blank?8:0));
    if (state) {
      wait=api.desktop_frame_wait();
      moving=Boolean(api.desktop_frame_moving());
      if (data.gpuShell) {
        if (state===1 || blank) ink=recordedInk(seen);
        // The ground was recorded on an atlas the settled frame no longer has.
        if (scene && ink && scene.ink.generation!==ink.generation) scene=undefined;
      } else {
        // Without a GPU the same brushes are painted by DisplayOS's own
        // pixel kernels, at a pace a processor keeps up with.
        wait=Math.max(wait,66);
        if (state===1 || blank) {
          const ptr=api.desktop_ink_pixels();
          if (ptr) painted=new Uint8ClampedArray(api.memory.buffer,ptr,width*height*4).slice();
          else state=0;
        }
      }
    }
  }
  if (!state) {
    scene=undefined;
    if (boot) api.desktop_request_boot();
    frame=api.desktop_render(...args);
    if (!frame) throw Error('Dawn の画面を作成できません。');
  }
  // A saved Japanese panel can paint immediately with the native bitmap
  // fallback. The regular refresh picks up the verified outline when ready.
  // Keep the optional 4.5 MB face off the clean desktop's initial request
  // path: it follows once the desktop stands. A saved composition can need
  // custom glyphs immediately.
  if (data.settled || saved?.config || data.draft || command !== undefined ||
      !['desktop-open','desktop-redraw','desktop-resize'].includes(data.op))
    loadOutlineIfNeeded();
  frameUs=Math.round((performance.now()-now)*1000);
  const pixels=frame?new Uint8ClampedArray(api.memory.buffer,frame,width*height*4).slice():painted??null;
  const len=frame?api.desktop_grain_count_bytes():0;
  if(len && data.gpuMotion){
    try{
      if(len<=288 || (len-288)%64 || len>288+50000*64) throw Error('粒の描画データが不正です。');
      scene={
        base:new Uint8ClampedArray(api.memory.buffer,api.desktop_boot_pixels(),width*height*4).slice(),
        records:new Uint8Array(api.memory.buffer,api.desktop_grain_bytes(),len).slice(),
        palette:new Float32Array(api.memory.buffer,api.desktop_grain_palette(),9).slice()
      };
    }finally{api.desktop_release_boot();}
  }
  const closed=[];
  for (const ticket of jobs) {
    if (api.desktop_has_ticket(ticket)) continue;
    jobs.delete(ticket);
    closed.push(ticket);
  }
  const terminal=api.desktop_active_terminal();
  const transcript = sample || terminal!==oldTerminal ? decoder.decode(
    new Uint8Array(
      api.memory.buffer,
      api.desktop_text_ptr(),
      api.desktop_text_len()
    )
  ) : undefined;
  self.postMessage(
    { id: data.id, width,height,density, pixels, scene, ink, same:state===2 && !ink && !pixels, wait, moving, look:desktopLook(), art:api.desktop_cursor_art(), panes:api.desktop_pane_count(), slot:api.desktop_host_slot_x(), outlineState,
      textRect:[...new Int32Array(api.memory.buffer,api.desktop_text_rect(),4)],
      spatialRect:[...new Int32Array(api.memory.buffer,api.desktop_spatial_rect(),4)],
      terminal, request, closed, ticket: api.desktop_ticket() >>> 0, caret: api.desktop_caret(), paletteOpen:Boolean(api.desktop_palette_open()),
      spatial:api.desktop_spatial_state(),
      draft: oldTerminal!==terminal || command!==undefined || ['desktop-history','desktop-complete'].includes(data.op) ? guestText(api.desktop_draft_ptr(),api.desktop_draft_len()) : undefined, cpuMotion:Boolean(len && data.cpuMotion),
      cursor: data.overlay ? undefined : pointerPatch(api.desktop_pointer_origin()), transcript, generation: api.desktop_generation(), placement:api.desktop_note_placement() },
    [...(pixels?[pixels.buffer]:[]),...(scene?[...(scene.base?[scene.base.buffer]:[]),...inkBuffers(scene.ink),scene.records.buffer,scene.palette.buffer]:[]),...inkBuffers(ink)]
  );
}
let queue = Promise.resolve();
self.onmessage = ({ data }) => {
  if (data.op==='probe') { self.postMessage({id:data.id,alive:true}); return; }
  queue = queue.then(async () => {
    let shelf, recovery, fingerprint;
    try {
      // A single page grants monotonically increasing supervisor tickets.
      // Service exchanges preserve this cursor. In particular a repeated
      // 'restore' must not write the previous version back a second time.
      if (['edit','task','import','export','save','restore','list-documents','documents','preview-import','checkpoint','discard-draft'].includes(data.op)) {
        if (typeof data.id !== 'bigint' || data.id <= lastWorkspaceTicket)
          throw Error('処理済みまたは未登録の作業です。');
        lastWorkspaceTicket = data.id;
      }
      switch (data.op) {
        case 'desktop-boot-sample': {
          const ptr=api.desktop_sample_boot(data.seconds);
          if (!ptr) throw Error('起動シーンの描画時間が不正です。');
          const pixels=new Uint8ClampedArray(api.memory.buffer,ptr,width*height*4).slice();
          self.postMessage({id:data.id,pixels},[pixels.buffer]);return;
        }
        case 'desktop-boot-release':
          api.desktop_release_boot();self.postMessage({id:data.id});return;
        case 'desktop-comparison': {
          const {width:w,density:d,values}=data;
          if (!api.desktop_comparison || !api.desktop_comparison_len ||
              !Number.isInteger(w) || w<240 || w>864 || ![1,2].includes(d) ||
              !Array.isArray(values) || values.length!==12 ||
              !Array.from(values).every((n,i)=>Number.isInteger(n) && n>=0 && n<=(i<4?255:0xffffffff))) {
            self.postMessage({id:data.id});return;
          }
          const [kind,phase,winner,visitor,...counters]=values;
          const render=()=>api.desktop_comparison(w,d,kind | phase<<8 | winner<<16 | visitor<<24,...counters);
          const ptr=await loadOutline() ? render() : 0;
          if (!ptr) {self.postMessage({id:data.id});return;}
          const len=api.desktop_comparison_len();
          if (!len || len%(w*d*d) || len>w*280*d*d) throw Error('比較表の大きさが不正です。');
          const pixels=new Uint8ClampedArray(api.memory.buffer,ptr,len*4).slice();
          self.postMessage({id:data.id,pixels},[pixels.buffer]);return;
        }
        case 'desktop-cursor-image': {
          // One of DisplayOS's pointer shapes, drawn for this density.
          const ptr=api.desktop_cursor_image(data.art,data.size), side=api.desktop_cursor_side(data.art,data.size);
          if (!ptr || !side) throw Error('ポインターの画像を作成できません。');
          const hot=api.desktop_cursor_hot();
          const pixels=new Uint8Array(api.memory.buffer,ptr,side*side*4).slice();
          self.postMessage({id:data.id,size:side,hot:[hot>>>16,hot&65535],pixels},[pixels.buffer]);return;
        }
        case 'desktop-window-fx': {
          // A window of the page arrives or leaves as grains on the desktop.
          const {enter,rect:[x,y,w,h],titleHeight,body,band,border,now}=data;
          const started=data.width===width && data.height===height &&
            Boolean(api.desktop_window_fx(enter,x,y,w,h,titleHeight,body,band,border,BigInt(now)));
          self.postMessage({id:data.id,started,ms:api.desktop_window_fx_ms(enter)});return;
        }
        case 'runtime-handoff':
          if (!exchangeService) throw Error('交代用の描画機能はありません。');
          self.postMessage({id:data.id, exchange:exchangeService(data.action,data.generation)});
          return;
        case 'attach':
          if (api) throw Error('描画機能は起動済みです。');
          ({ exports: api } = await WebAssembly.instantiate(data.module));
          if (data.variant) {
            const { bindService } = await import('./runtime-pair.mjs');
            ({api, exchange:exchangeService} = await bindService(api,data.variant));
          }
          renderer=exchangeRenderer(data.module,api,prepareExchange);
          outline=data.outline;
          bindStorage(data.port);
          self.postMessage({id:data.id});
          return;
        case 'rebind-storage':
        case 'init':
          if (data.op==='rebind-storage') {
            if (!state || !data.resume || !(data.port instanceof MessagePort) ||
                typeof data.id!=='bigint' || data.id<=lastWorkspaceTicket)
              throw Error('保存サービスに再接続できません。');
            // Only a draft can be in flight outside the display queue.
            // The old storage worker is gone. Release its reply waiter,
            // then read the actual committed head from the new writer.
            for (const pending of waiting.values()) {
              if (pending.op !== 'checkpoint') throw Error('保存操作が完了していません。');
            }
            for (const {resume} of waiting.values()) resume({error:'復旧記録の確定は未確認です。'});
            waiting.clear();
            bindStorage(data.port);
          } else if (state) throw Error('作業面は既に開いています。');
          const opened = await exchange('open');
          if (data.resume) {
            // Only open or supervisor reattachment can install a draft. Read
            // the durable head first. Never turn recovery into a write.
            const {id,base,draft,unconfirmedSave} = data.resume;
            const possibleCommit = unconfirmedSave && revision === base + 1;
            if (entry.id !== id || (revision !== base && !possibleCommit) ||
                typeof data.id !== 'bigint' || data.id <= lastWorkspaceTicket)
              throw Error('書類または保存版が変わっています。');
            state = validate(draft);
            lastWorkspaceTicket = data.id;
            break;
          }
          fingerprint=opened.fingerprint;
          if (opened.blocked) recovery = {blocked:true};
          if (opened.draft && writable) {
            state = validate(opened.draft.state);
            recovery = {selection:opened.draft.selection,sequence:opened.draft.sequence};
          }
          // A saved panel must be sampled before the desktop is drawn.
          // A plain note has no desktop pixels until its tool is opened.
          if (data.deferNote && !state.task) {
            self.postMessage({id:data.id,state,revision,writable,canRestore,entry,recovery,fingerprint,noteDeferred:true});
            return;
          }
          break;
        case 'desktop-pointer': movePointer(data); return;
        case 'desktop-boot-table': case 'desktop-open': case 'desktop-command': case 'desktop-history': case 'desktop-complete': case 'desktop-result': case 'desktop-redraw': case 'desktop-gesture': case 'desktop-key': case 'desktop-resize': case 'desktop-scroll': case 'desktop-press':
          await desktop(data);return;
        case 'note-switch': {
          if (!writable) throw Error('編集できるタブで変更してください。');
          const vote=await renderer.switchPlan(data.plan,data.arm);
          self.postMessage({id:data.id,...vote});
          return;
        }
        case 'checkpoint':
        case 'discard-draft': {
          if (!writable || data.documentId !== entry.id || data.revision !== revision ||
              (data.op === 'checkpoint' && !sameState(state,data.snapshot)))
            throw Error('復旧対象が変わりました。');
          // The port clones the verified state now. StorageOS serializes
          // commits on this port, so typing need not wait for disk sync.
          const result = storage(data.op,{documentId:entry.id,selection:data.selection});
          if (data.op === 'discard-draft') {
            const {sequence} = await result;
            self.postMessage({id:data.id,sequence});
          } else {
            result.then(({sequence})=>self.postMessage({id:data.id,sequence}),
              err=>self.postMessage({id:data.id,error:err.message}));
          }
          return;
        }
        case 'edit': state = validate({ ...state, note: data.note, side: data.side, light: data.light }); break;
        case 'task': state = validate({ ...state, ...createTask(data.request) }); break;
        case 'export':
          self.postMessage({id:data.id, project:exportProject(state, renderer.compilePanel)});
          return;
        case 'preview-import':
          importProject(data.project, renderer.compilePanel);
          self.postMessage({id:data.id});
          return;
        case 'import': state = importProject(data.project, renderer.compilePanel); break;
        case 'list-documents': {
          const {shelf} = await storage('list-documents');
          if (shelf.revision !== revision || shelf.documents[0].id !== entry.id)
            throw Error('書類が更新されました。開き直してください。');
          self.postMessage({id:data.id,shelf});
          return;
        }
        case 'documents': shelf = await exchange(data.op,{action:data.action}); break;
        case 'save': case 'restore': await exchange(data.op,{caret:data.caret}); break;
        default: throw new Error('未知の表示操作です。');
      }
      let painted=renderer.draw(state, data.seen, data.op==='edit' && data.composing===true);
      if (await loadOutlineIfNeeded()) {
        const initial=painted.transition;
        painted=renderer.draw(state, 0);
        painted.transition??=initial;
      }
      self.postMessage({ id:data.id, state, revision, writable, canRestore, entry, recovery, fingerprint, shelf, ...painted, look:desktopLook(),
        sequence:data.sequence, placement:api.desktop_note_placement() }, [painted.pixels.buffer]);
    } catch (err) {
      // No request reached the page if construction of this frame failed.
      if (data.begun && jobs.delete(data.begun))
        api.desktop_result(data.begun,desktopInput('実行要求を送信できませんでした。'));
      self.postMessage({ id: data.id, error: err.message,
        rejectedBeforeCommit:err.rejectedBeforeCommit === true });
    }
  });
};
