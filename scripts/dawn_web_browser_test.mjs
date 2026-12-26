// Local browser diagnostics for the direct Wasm services.
import { chromium, firefox, webkit } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { performance } from 'node:perf_hooks';
import { NO_USERLAND } from '../web/dawn-wasm/site/console.mjs';

const url = process.argv[2];
const engine = {chromium, firefox, webkit}[process.argv[3] || 'chromium'];
if (!url) throw new Error('Pass the URL of a packaged Dawn workbench');
const profile = await mkdtemp(join(tmpdir(),'kagiroi-dawn-browser-'));
const text = '検証用メモ\n- [ ] 同じ作業を続ける 🌅';
const results = {role:'diagnostic_fallback', acceptance_eligible:false, release_proof:false, tests:[]};
let context;
async function compileRoster(inspector) {
  return await inspector.evaluate(async()=>{
    const report=await (await fetch('./system.json')).json();
    // Compile each actual boot URL against the compiler inventory, including
    // targets the current desktop session did not load itself.
    const boot=new Map([
      ['displayos','display'],['storageos','storage'],['orchestratoros','orchestrator'],
      ['linux_compat_guest','linux'],['networkos','network'],['diagnosticsos','diagnostics'],
      ['kagiroi_kernel','kernel'],
    ]);
    const targets=await Promise.all(report.targets.map(async({image,entry,module})=>{
      const path=boot.get(image) ?? 'system/'+image;
      const code=await WebAssembly.compileStreaming(fetch('./'+path+'.wasm',{integrity:module.integrity}));
      if(!WebAssembly.Module.exports(code).some(item=>item.name===entry && item.kind==='function')) throw Error(image+' entry');
      const names=WebAssembly.Module.exports(code).map(item=>item.name);
      const hasNetworkSlot=['codex_app_server','net_socket_v1_demo','networkos'].includes(image);
      for(const exportName of ['browser_net_bootinfo','browser_net_cap_buffer','browser_delegate_net_slot','browser_net_page_address']){
        if(names.includes(exportName)!==hasNetworkSlot) throw Error(image+' unexpected slot export '+exportName);
      }
      if(entry==='_start'){
        const imports={kagiroi:{syscall(){throw Error('unexpected trap');},kernel_syscall(){throw Error('unexpected trap');},wait(){throw Error('unexpected wait');},monotonic_ticks:()=>0n}};
        const {exports:app}=await WebAssembly.instantiate(code,imports);
        const ptr=app.browser_process_bootinfo()>>>0;
        if(!ptr || ptr%8)throw Error(image+' BootInfo');
        const b=new DataView(app.memory.buffer,ptr,40);
        if(b.getUint32(0,true)!==0x4b414249 || b.getUint8(10)!==3 || b.getUint8(12)!==32 || b.getUint8(13)!==3 || b.getBigUint64(24,true)!==1n)throw Error(image+' BootInfo ABI');
      }
      return image;
    }));
    return {targets,compiled:report.compiled_all,boot:report.full_boot_verified};
  });
}

async function launch() {
  context = await engine.launchPersistentContext(profile, {channel:engine===chromium?'chromium':undefined,viewport:{width:1152,height:900}});
  // A test seat between an app's Worker and the page: it records what the
  // app's notifications were, and can deliver one twice or deliver an old
  // one again. The page's own handler does everything else, unchanged.
  await context.addInitScript(() => {
    const Native = window.Worker;
    const messages = Object.getOwnPropertyDescriptor(Native.prototype, 'onmessage');
    window.nativeAppWorkers = [];
    window.Worker = class extends Native {
      constructor(url, options) {
        super(url, options);
        if (String(url).endsWith('/display.mjs')) {
          const requests = new Map();
          const post = this.postMessage.bind(this);
          this.postMessage = (message, ...rest) => {
            if (message.op === 'desktop-pointer') requests.set(message.id, message);
            return post(message, ...rest);
          };
          this.addEventListener('message', ({data}) => {
            const request = requests.get(data.id);
            if (!request) return;
            requests.delete(data.id);
            window.dawnTestPointer = {x:request.x, y:request.y, art:data.art};
          });
        }
        if (!String(url).endsWith('/native-worker.mjs')) return;
        const seat = { notifies: [] };
        window.nativeAppWorkers.push(seat);
        let handler = null;
        Object.defineProperty(this, 'onmessage', {
          configurable: true,
          get: () => handler,
          set: (page) => {
            handler = page;
            messages.set.call(this, page && ((event) => {
              // A first client that opened its socket and then cannot show its window.
              if (event.data?.type === 'frame' && sessionStorage.getItem('test-first-window') === 'fail')
                return page({ data: { type: 'error', message: 'injected first window failure' } });
              if (event.data?.type !== 'notify') return page(event);
              seat.notifies.push(event.data);
              for (const data of window.nativeNotifyPlan?.(event.data) ?? [event.data]) page({ data });
            }));
          }
        });
      }
    };
  });
  return context.pages()[0];
}
async function open(page) {
  await page.goto(url);
  await page.locator('#desktop-line:enabled').waitFor({state:'attached'});
  await page.keyboard.press('F2');
  await page.locator('#notes-tab').click();
  await page.locator('#note:enabled').waitFor();
}
async function status(page, fragment) {
  await page.waitForFunction(value => document.querySelector('#status')?.textContent.includes(value),fragment);
}
try {
  let page = await launch();
  results.browser = context.browser()?.version() || await page.evaluate(()=>navigator.userAgent);
  const fetched = [];
  context.on('request',req=>fetched.push(new URL(req.url()).pathname));
  let t = performance.now();
  await page.goto(url);
  const line=page.locator('#desktop-line');
  await line.waitFor({state:'visible'});
  await page.locator('#desktop-line:enabled').waitFor();
  results.default_dawn_ms=Math.round(performance.now()-t);
  async function shell(command){
    const before=await page.locator('#desktop-transcript').textContent();
    const prompt=page.locator('#desktop-line');
    await prompt.fill(command);await prompt.press('Enter');
    await page.waitForFunction(()=>document.getElementById('desktop-line').value==='' && !document.getElementById('desktop-line').disabled);
    const after=await page.locator('#desktop-transcript').textContent();
    return after.slice(before.length);
  }
  assert.match(await shell('shell show'),/side = right/);
  const move=(x,y)=>page.mouse.move(x,y);
  assert.equal(await page.locator('#tools').getAttribute('open'), null);
  assert.equal(await page.locator('#tool-window').isVisible(), false);
  assert.equal(await page.locator('#last-window').isVisible(), false);
  assert(await page.locator('#dawn-desktop').evaluate(c =>
    c.clientWidth === innerWidth && c.clientHeight === innerHeight && c.width===innerWidth && c.height===innerHeight));
  await page.locator('#dawn-desktop').click({position:{x:120,y:100}});
  await page.keyboard.type('shell show');
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.querySelector('#desktop-transcript').textContent.split('kagi-sh> shell show').length === 3);
  results.tests.push('boot-straight-to-dawn-and-type-on-the-display');
  if (await page.evaluate(()=>document.fullscreenEnabled)) {
    await page.keyboard.press('F2');
    await page.locator('#fullscreen').click();
    await page.waitForFunction(()=>document.fullscreenElement===document.documentElement);
    await page.keyboard.press('F2');
    await page.locator('#fullscreen').click();
    await page.waitForFunction(()=>!document.fullscreenElement);
    results.tests.push('enter-and-leave-browser-fullscreen');
  }

  // DisplayOS chooses the artwork for the position: the I-beam over terminal
  // text. desktop-webgpu.mjs checks that it is drawn and removed cleanly.
  // Leaving full screen resizes the page a moment before the desktop is drawn
  // at that size. A single move in between is measured on the old canvas.
  await page.waitForFunction(({width,height}) => {
    const c=document.querySelector('#dawn-desktop');
    return c.width===width && c.height===height;
  }, page.viewportSize());
  await move(451,335);
  await page.waitForFunction(()=>{
    const p=window.dawnTestPointer;
    return p?.x===451 && p.y===335 && p.art===1;
  },null,{timeout:5000});
  await page.mouse.move(-1,-1);
  results.tests.push('displayos-selects-the-text-pointer');

  // Drop the Start header on the Windows card below it. Check the exact
  // order before and after, and again when reopening the saved layout.
  assert.match(await shell('shell show'),/^panels = start-here, windows$/m);
  await move(960,68);await page.mouse.down();await move(960,380);await page.mouse.up();
  assert.match(await shell('shell show'),/^panels = windows, start-here$/m);
  results.tests.push('native-panel-drop-through-browser-pointer');
  await page.mouse.click(1152-14-14-30,20);
  assert.match(await shell('shell show'),/side = left/);
  await shell('theme light');
  assert.match(await shell('shell show'),/theme = paper/);
  await shell('shell theme midnight');
  await page.keyboard.press('Control+p');
  await page.getByRole('textbox',{name:'コマンドパレット',exact:true}).waitFor({state:'attached'});
  await page.keyboard.type('aurora');
  await page.keyboard.press('Enter');
  await page.locator('#desktop-line[aria-label="kagi-sh"]').waitFor({state:'attached'});
  assert.match(await shell('shell show'),/light = aurora/);
  await page.mouse.click(134,20);
  await page.waitForFunction(()=>document.querySelector('#desktop-transcript').textContent==='');
  await shell('help');
  await page.mouse.click(83,20);
  await page.waitForFunction(()=>document.querySelector('#desktop-transcript').textContent.includes('theme light'));
  const savedViewport=page.viewportSize();
  for(const [w,h] of [[390,844],[1630,533]]) {
    await page.setViewportSize({width:w,height:h});
    await page.waitForFunction(([w,h])=>{
      const c=document.querySelector('#dawn-desktop'),rect=c.getBoundingClientRect();
      return rect.x===0 && rect.y===0 && Math.abs(rect.width-w)<1 && Math.abs(rect.height-h)<1 &&
        Math.abs(c.width/c.height - w/h)<0.005;
    },[w,h]);
    assert.match(await shell('shell show'),/side = left/);
  }
  await page.setViewportSize(savedViewport);
  results.desktop_renderer=await page.locator('#dawn-desktop').getAttribute('data-renderer');
  results.tests.push('native-click-theme-palette-and-independent-terminals','portrait-and-wide-reflow-retain-state');
  assert.match(await shell('shell side left'),/side = left/);
  assert.match(await shell('shell light aurora'),/light = aurora/);
  assert.match(await shell('shell save'),/^構成を保存しました。$/m);
  assert.match(await shell('shell side right'),/side = right/);
  assert.match(await shell('shell load'),/side = left/);
  const readOnly=await context.newPage();await readOnly.goto(url);
  await readOnly.locator('#desktop-line:enabled').waitFor();
  await readOnly.locator('#desktop-line').fill('shell save');await readOnly.locator('#desktop-line').press('Enter');
  await readOnly.waitForFunction(()=>document.querySelector('#desktop-transcript').textContent.includes('shell: 保存できませんでした'));
  await readOnly.close();
  await page.reload();await page.locator('#desktop-line:enabled').waitFor();
  const reopened=await shell('shell show');
  assert.match(reopened,/side = left/);assert.match(reopened,/light = aurora/);
  assert.match(reopened,/^panels = windows, start-here$/m);
  assert.match(await shell('shell reset'),/side = right/);
  assert.match(await shell('shell theme paper'), /^theme = paper$/m);
  assert.match(await shell('shell app notes Notes | shell show'), /^app\.notes = Notes \| shell show$/m);
  assert.match(await shell('shell reset'), /side = right/);
  results.tests.push('native-theme-and-launch-entry-through-web-shell');
  const surface=await page.locator('#dawn-desktop').evaluate(canvas=>[canvas.width,canvas.height]);
  assert.deepEqual(surface,[savedViewport.width,savedViewport.height]);
  results.tests.push('default-native-dawn-shell','native-composition-save-load-and-reopen','native-shell-readonly-lease');
  t=performance.now();
  await open(page);
  assert(await page.locator('#dawn-desktop').isVisible());
  assert(await page.locator('#tool-window').isVisible());
  results.tests.push('note-window-over-running-dawn');
  results.first_open_ms = Math.round(performance.now()-t);
  // The bundle says whether it carries the Linux userland. Both kinds start the
  // same services: the network service runs in the worker script it shares
  // with the Linux terminal, so that worker is expected in both. What differs
  // is the terminal itself.
  const bundle = await page.evaluate(async () => {
    const modules = await (await fetch('./modules.json')).json();
    return {generation: new URL('./', location.href).pathname.split('/').at(-2), linux_userland: modules.linux_userland !== false};
  });
  results.bundle = bundle;
  if (engine === chromium) assert.deepEqual(page.workers().map(w=>new URL(w.url()).pathname.split('/').slice(-2).join('/')).map(name=>name.endsWith('/display.mjs')?'display':name.endsWith('/storage.mjs')?'storage':name).sort(),['display','linux/worker.mjs','storage']);
  if (bundle.linux_userland) {
    assert.equal(await page.locator('#linux-tab').getAttribute('hidden'), null);
    results.tests.push('full-bundle-offers-the-linux-terminal');
  } else {
    // No terminal is offered, and it cannot be opened.
    assert.notEqual(await page.locator('#linux-tab').getAttribute('hidden'), null);
    assert(await page.locator('#open').isDisabled());
    assert.equal(await page.locator('#linux-status').textContent(), NO_USERLAND);
    results.tests.push('lite-bundle-offers-no-linux-terminal');
  }
  // OrchestratorOS takes the kernel's hand-over and asks for the services one
  // at a time; nothing it did not ask for can be reported as started.
  const handover = await page.evaluate(async () => {
    const {startSupervisor} = await import('./orchestrator.mjs');
    const {bootKernel} = await import('./native.mjs');
    const manifest = await (await fetch('./modules.json')).json();
    const module = await WebAssembly.compileStreaming(fetch('./orchestrator.wasm'));
    const kernel = await bootKernel(manifest.kernel);
    const s = await startSupervisor(module, manifest.topology, kernel);
    const name = () => new TextDecoder().decode(new Uint8Array(s.memory.buffer, s.app_name_input(), s.start_name()));
    const record = () => JSON.parse(new TextDecoder().decode(new Uint8Array(s.memory.buffer, s.boot_record_input(), s.boot_record())));
    const facts = [Number(s.topology_input(1) === 0), Number(s.start_report(3, true)), Number(s.launcher_unit() !== 0)];
    const asked = [];
    const ask = () => {
      const id = s.start_next() >>> 0;
      if (!id) return 0;
      const unit = s.start_unit(id) >>> 0, domain = kernel.adopt(unit);
      // One request at a time, for a unit that may answer its service and not run as an app.
      if (s.start_next() !== 0 || s.start_unit(id === 1 ? 2 : 1) !== 0 || !domain.permits(2) || domain.permits(1)) throw Error('request ' + id);
      asked.push([id, name()]);
      if (s.start_report(id === 1 ? 2 : 1, true) || !s.start_report(id, true) || s.start_report(id, true)) throw Error('report ' + id);
      return id;
    };
    while (ask()) {}
    // The session and the diagnostics wait for the mounted workspace.
    facts.push(asked.length, Number(s.boot_operable()), Number(s.storage_mounted()));
    while (ask()) {}
    // What follows the session waits for its first window. The launcher's
    // unit exists with the session; the first app it spawns while the boot
    // is going is the session's first client. Nothing more is asked for
    // until that client's window was mapped and the client ended cleanly.
    facts.push(asked.length, Number(s.boot_operable()), Number(s.launcher_unit() !== 0));
    const probe = new TextEncoder().encode('wayland_probe_xdg_toplevel');
    new Uint8Array(s.memory.buffer, s.app_name_input(), probe.length).set(probe);
    const client = s.app_spawn(probe.length) >>> 0;
    facts.push(Number(client !== 0), s.start_next(), Number(s.wayland_window_mapped()), s.start_next());
    // The client ends as an app does: its unit in the kernel, then the word to OrchestratorOS.
    if (!kernel.adopt(client).retire(0)) throw Error('session client');
    s.app_ended(client, 0);
    while (ask()) {}
    facts.push(asked.length, Number(s.boot_operable()), s.boot_failed());
    // The hand-over was taken once: a second supervisor on this kernel does not boot.
    let second = 'booted';
    try { await startSupervisor(module, manifest.topology, kernel); } catch { second = 'refused'; }
    return {facts, asked, second, record: record(), live: kernel.domainCount()};
  });
  assert.deepEqual(handover.facts, [1,0,0, 3,0,1, 4,0,1, 1,0,1,0, 6,1,0]);
  assert.deepEqual(handover.asked, [[1,'storage'],[2,'display.core'],[3,'display.interactive'],[4,'wayland.session'],[5,'diagnostics'],[6,'network']]);
  assert.equal(handover.second, 'refused');
  assert.equal(handover.live, 7);
  assert.equal(handover.record.schema, 'kagiroi.boot_record.v1');
  assert.deepEqual(handover.record.steps.map(step => step.step === 'milestone' ? step.name : step.step + ':' + (step.service ?? step.app ?? step.first_unit ?? step.outcome)),
    ['handover:1','requested:storage','started:storage','requested:display.core','started:display.core','requested:display.interactive','started:display.interactive',
     'storage_mounted','requested:wayland.session','started:wayland.session','session_client:wayland_probe_xdg_toplevel','wayland_window_mapped','session_client_ended:0',
     'requested:diagnostics','started:diagnostics','requested:network','started:network']);
  assert.deepEqual([handover.record.operable, handover.record.failed_stage, handover.record.units_live, handover.record.replies_pending], [true, null, 7, 0]);
  results.tests.push('native-orchestrator-topology-and-frame-grant','boot-handover-taken-once-and-services-requested-in-topology-order');
  // The kernel's notification endpoints, on a kernel of their own: who may
  // notify whom, what a domain that ended leaves behind, and that taking
  // notifications up says how many there were.
  const endpoints = await page.evaluate(async () => {
    const m=await (await fetch('./modules.json')).json();
    const {instance:{exports:k}}=await WebAssembly.instantiateStreaming(fetch('./kernel.wasm',{integrity:m.kernel.integrity}));
    if (!k.kernel_entry(...crypto.getRandomValues(new BigUint64Array(4)))) return 'boot';
    const W=2, EPERM=-1;
    const root=k.first_unit_root(), res=Number(root>>32n), rr=Number(root&0xffffffffn), first=k.first_unit(), rm=k.handover_take();
    const create=rights=>k.unit_create(first,res,rr,rm,rights), bind=(receiver,sender)=>k.notify_bind(first,res,rr,rm,receiver,sender);
    // The hand-over is taken once, and only its holder creates a unit or binds a notification.
    if (first!==1 || (res>>>28)!==0xE || !rr || !rm || k.handover_take()!==0n || 'domain_create' in k) return 'hand-over';
    if (k.unit_create(first,res,rr,rm^1n,1) || k.unit_create(first,res,rr&~1,rm,1) || k.unit_create(first,res^1,rr,rm,1) || k.unit_create(2,res,rr,rm,1)
      || create(0) || create(4) || create(16) || k.units_live()!==0) return 'unit created without the root capability';
    const parent=create(2), app=create(1), other=create(1);
    if (k.units_live()!==3 || k.notify_bind(first,res,rr,rm^1n,parent,app)!==0n || k.notify_bind(app,res,rr,rm,parent,app)!==0n) return 'bound without the root capability';
    if (k.notify_resource(app)!==0 || bind(app,app)!==0n || bind(0,app)!==0n || bind(parent,0)!==0n) return 'bind refused';
    const mac=bind(parent,app), id=k.notify_resource(app)>>>0;
    if (!mac || !id || (id>>>28)!==0xD || k.notify_take(parent)!==0 || k.notify_accepted(app)!==0) return 'bind';
    // Another domain cannot use the capability; nor can its holder with other rights or another MAC.
    if (k.notify_signal(other,id,W,mac)!==EPERM || k.notify_signal(app,id,1,mac)!==EPERM || k.notify_signal(app,id,W|1,mac)!==EPERM
      || k.notify_signal(app,id,W,mac^1n)!==EPERM || k.notify_signal(app,id^1,W,mac)!==EPERM) return 'forged';
    if (k.notify_take(parent)!==0 || k.notify_accepted(app)!==0) return 'refusal left a trace';
    // A notification may repeat: each is recorded, and one look takes them all up.
    if (k.notify_signal(app,id,W,mac)!==0 || k.notify_signal(app,id,W,mac)!==0 || k.notify_accepted(app)!==2) return 'signal';
    if (k.notify_take(app)!==0 || k.notify_take(parent)!==2 || k.notify_take(parent)!==0) return 'take';
    // The sender ends: its capability is refused at once and after its slot has a next generation.
    if (!k.domain_complete(app,0) || k.notify_signal(app,id,W,mac)!==EPERM || k.domain_reap(app)!==0) return 'ended sender';
    const next=create(1);
    if ((next&0xfff)!==(app&0xfff) || next===app) return 'slot not reused';
    if (k.notify_signal(next,id,W,mac)!==EPERM || k.notify_signal(app,id,W,mac)!==EPERM || k.notify_resource(next)!==0) return 'stale sender';
    const nextMac=bind(parent,next), nextId=k.notify_resource(next)>>>0;
    if (!nextMac || nextId===id || k.notify_signal(next,id,W,nextMac)!==EPERM || k.notify_signal(next,nextId,W,mac)!==EPERM) return 'old capability on the new endpoint';
    if (k.notify_take(parent)!==0 || k.notify_accepted(next)!==0) return 'stale notification reached the receiver';
    if (k.notify_signal(next,nextId,W,nextMac)!==0 || k.notify_take(parent)!==1) return 'new endpoint';
    // The receiver ends: nothing reaches it, and the next owner of its slot starts with nothing.
    if (k.notify_signal(next,nextId,W,nextMac)!==0 || !k.domain_complete(parent,0) || k.domain_reap(parent)!==0) return 'ending receiver';
    if (k.notify_signal(next,nextId,W,nextMac)!==EPERM || k.notify_resource(next)!==0) return 'ended receiver';
    const heir=create(2);
    if ((heir&0xfff)!==(parent&0xfff) || k.notify_take(heir)!==0 || k.notify_take(parent)!==0) return 'mailbox inherited';
    return 'ok';
  });
  assert.equal(endpoints, 'ok');
  results.tests.push('native-kernel-notification-binding-stale-generation-and-take','kernel-creates-units-only-for-the-root-capability');
  const domains = await page.evaluate(async () => {
    const m=await (await fetch('./modules.json')).json();
    const {instance:{exports:k}}=await WebAssembly.instantiateStreaming(fetch('./kernel.wasm',{integrity:m.kernel.integrity}));
    const keys=crypto.getRandomValues(new BigUint64Array(4));
    if (!k.kernel_entry(...keys)) return false;
    const root=k.first_unit_root(), res=Number(root>>32n), rr=Number(root&0xffffffffn), unit=k.first_unit(), rm=k.handover_take();
    const create=rights=>k.unit_create(unit,res,rr,rm,rights), bind=(receiver,sender)=>k.notify_bind(unit,res,rr,rm,receiver,sender);
    const pid=create(1), first=k.domain_grant(pid), second=create(1);
    if (!bind || !k.domain_authorized(pid,1,first) || k.domain_authorized(second,1,first) || k.domain_authorized(pid,2,first)) return false;
    if (k.domain_reap(pid)!==-11 || !k.domain_complete(pid,37) || k.domain_authorized(pid,1,first) || k.domain_complete(pid,0)) return false;
    if(k.domain_reap(pid)!==37 || k.domain_reap(pid)!==-2) return false;
    const next=create(1);
    return pid!==next && !k.domain_authorized(pid,1,first) && !k.domain_authorized(next,1,first);
  });
  assert(domains);
  await page.evaluate(async () => {
    const { bundleConfig } = await import('./assets.mjs');
    const { verifiedModule, bootKernel } = await import('./native.mjs');
    const { startSupervisor } = await import('./orchestrator.mjs');
    const manifest = await bundleConfig('modules.json');
    const k = await bootKernel(manifest.kernel);
    const svc = await startSupervisor(await verifiedModule('./orchestrator.wasm', manifest.orchestrator), manifest.topology, k);
    // Two units of its own asking: the storage service's, then the display core's.
    const unit = () => { const id = svc.start_next() >>> 0, domain = k.adopt(svc.start_unit(id) >>> 0); if (!svc.start_report(id, true)) throw Error('start'); return domain; };
    const a = unit(), b = unit();
    const tickets = Array.from({length:64}, () => svc.register_reply(a.pid));
    if (tickets.includes(0n) || new Set(tickets).size!==64 || svc.register_reply(b.pid)!==0n) throw Error('unbounded registration');
    for (const id of tickets) {
      if (svc.consume_reply(b.pid,id,false) || !svc.consume_reply(a.pid,id,true) || svc.consume_reply(a.pid,id,false)) throw Error('reply crossed owner or cancellation');
    }
    const id=svc.register_reply(b.pid);
    if (id<=tickets.at(-1) || !svc.consume_reply(b.pid,id,false) || svc.consume_reply(b.pid,id,false)) throw Error('duplicate completion');
    a.retire(); b.retire();
  });
  results.tests.push('shared-libos-wait-owner-cancel-budget-and-once-only-resume');
  results.tests.push('native-kernel-domain-rights-and-stale-generation','native-completion-store-exactly-once-reap');
  await page.keyboard.press('F2');
  await page.getByRole('link',{name:'Kagiroi アプリ'}).click();
  const select=page.locator('#native-program'), run=page.locator('#native-run');
  async function launchNative(name,expected,code=0) {
    await select.selectOption(name); await run.click();
    await page.waitForFunction(value=>document.querySelector('#native-status').textContent==='終了コード '+value,code);
    assert.match(await page.locator('#native-output').textContent(),expected);
  }
  const bootRecord = async () => JSON.parse(await page.locator('#boot-record').textContent());
  const services = ['storage','display.core','display.interactive','wayland.session','diagnostics','network'];
  const bootTrace = record => record.steps.map(step => step.step === 'milestone' ? step.name : step.step + ':' + (step.service ?? step.stage ?? step.app ?? step.first_unit ?? step.outcome));
  const afterBoot = await bootRecord();
  // The session's first client is spawned while the session is being started,
  // and what follows the session is asked for after its window was mapped and it ended.
  const sessionWindow = ['requested:wayland.session', 'session_client:wayland_probe_xdg_toplevel', 'started:wayland.session', 'wayland_window_mapped', 'session_client_ended:0'];
  assert.deepEqual(bootTrace(afterBoot), ['handover:1', ...services.flatMap(name => name === 'display.interactive'
    ? ['requested:' + name, 'storage_mounted', 'started:' + name]
    : name === 'wayland.session' ? sessionWindow : ['requested:' + name, 'started:' + name])]);
  assert.deepEqual([afterBoot.operable, afterBoot.failed_stage, afterBoot.units_live], [true, null, 7]);
  assert.deepEqual([afterBoot.page.mode, afterBoot.page.workers_created, afterBoot.page.workers_live, afterBoot.page.halted, afterBoot.page.reclaimed], ['normal', ['storage','display'], 2, null, null]);
  await launchNative('wayland_probe_xdg_toplevel', /KAGIROI_WL_PROBE_EXIT status=0/);
  {
    // The first app run from Dawn's UI closes the record: its unit was issued
    // for OrchestratorOS with the rights of its contract, and it ended.
    const record = await bootRecord(), steps = record.steps;
    assert.deepEqual(bootTrace(record).slice(-2), ['first_app:wayland_probe_xdg_toplevel', 'first_app_ended:0']);
    const requested = steps.filter(step => step.step === 'requested'), started = steps.filter(step => step.step === 'started');
    assert.deepEqual(requested.map(step => [step.service, step.unit]), started.map(step => [step.service, step.unit]));
    assert(requested.every(step => step.rights === 2 && (step.unit >>> 12) > 0 && (step.unit & 0xfff) >= 6));
    assert.equal(new Set(requested.map(step => step.unit)).size, services.length);
    assert.deepEqual([steps[0].first_unit, steps[0].root_resource], [1, '0xe0000001']);
    assert(steps[0].root_rights > 0);
    const app = steps.at(-2);
    assert.deepEqual([app.rights, steps.at(-1).unit], [1, app.unit]);
    assert(!requested.some(step => step.unit === app.unit));
    assert.match(record.page.generation, /^[0-9a-f]{64}$/);
    assert.match(record.page.kernel_boot, /^[0-9a-f-]{36}$/);
    assert(['schema','role','acceptance_eligible','release_proof'].every(key => key in record) && record.acceptance_eligible === false && record.release_proof === false);
    assert(!/mac|token|secret/i.test(JSON.stringify(record)));
    results.boot_record = record;
    results.tests.push('one-boot-record-from-handover-through-service-starts-to-first-app');
  }
  const pixels=await page.locator('#wayland-frame').evaluate(canvas=>{
    const copy=document.createElement('canvas');
    copy.width=canvas.width;copy.height=canvas.height;
    const context=copy.getContext('2d');context.drawImage(canvas,0,0);
    const bytes=context.getImageData(0,0,copy.width,copy.height).data;
    return {width:copy.width,height:copy.height,renderer:canvas.dataset.renderer,pixels:[...bytes]};
  });
  assert.equal(pixels.width,32);assert.equal(pixels.height,32);
  assert(['webgpu','webgl2','2d'].includes(pixels.renderer));
  for(let y=0;y<32;y++)for(let x=0;x<32;x++){
    const i=4*(y*32+x);
    assert.deepEqual(pixels.pixels.slice(i,i+4),((x>>3)+(y>>3))%2?[242,246,255,255]:[32,144,255,255]);
  }
  results.wayland_renderer=pixels.renderer;
  results.tests.push('native-xdg-toplevel-configure-ack-commit-all-1024-pixels');
  await launchNative('hello_world',/^Hello from Kagiroi User Space!\n$/);
  await launchNative('win_hello',/^Hello from Kagiroi Windows Compat!\n$/);
  {
    // One run of the real app from Dawn's normal UI. The app always exits 0, so
    // what is observed is the receiver: its parent registered a request, the
    // kernel recorded the app's notification, and the parent adopted the
    // matching reply once, although the same notification is delivered twice.
    const ipcLines = async () => (await page.locator('#native-ipc').textContent()).trim().split('\n').map(line => JSON.parse(line));
    const pongs = async () => (await page.locator('#native-output').textContent()).split('IPC 応答 · pong\n').length - 1;
    await page.evaluate(() => { window.nativeNotifyPlan = (own) => { window.firstNotify = own; return [own, own]; }; });
    const before = await page.evaluate(() => window.nativeAppWorkers.length);
    await launchNative('proc_ipc_demo',/IPC 応答 · pong\n/);
    const first = await ipcLines();
    const sent = await page.evaluate((at) => window.nativeAppWorkers[at].notifies.map(n => [n.pid, n.rights, Number.isInteger(n.call) && n.call !== 0]), before);
    // What the app itself saw of its kernel call: the line it prints says
    // whether the call succeeded, and it prints it once.
    const doorbells = async () => (await page.locator('#native-output').textContent()).match(/doorbell signals=\d/g);
    assert.deepEqual(await doorbells(), ['doorbell signals=1']);
    assert.equal(await pongs(), 1);
    assert.deepEqual(first.map(r => [r.signals, r.kernel_accepted, r.kernel_refused, r.receiver_acknowledged, r.receiver_adopted, r.reply]),
      [[1,1,0,1,1,'pong'],[2,2,0,2,1,'pong'],[2,2,0,2,1,'pong']]);
    const done = first.at(-1);
    // The app's saved stack was replayed up to its kernel call once: it sent
    // its notification once, naming its own run, and the call returned once,
    // with the kernel's verdict on that notification.
    assert.deepEqual(sent, [[done.pid, 2, true]]);
    assert.deepEqual(done.app_returns, [0]);
    // The outcome is taken once: the second take finds none (-ENOENT, as the native wait answers).
    assert.deepEqual(done.exit, {code:0, reaped:true, reaped_again:-2});
    assert(first.every(r => r.schema==='kagiroi.proc_ipc_run.v1' && r.pid===done.pid && r.request===done.request && r.boot===done.boot
      && r.role==='diagnostic_fallback' && r.acceptance_eligible===false && r.release_proof===false));
    assert(!JSON.stringify(first).includes(await page.evaluate(() => window.firstNotify.mac.toString())));
    results.tests.push('real-app-reply-adopted-once-under-repeated-notification','kernel-verdict-wait-sends-the-notification-once','exit-outcome-reaped-once-in-the-same-run');
    // The next run gets the same slot in its next generation. The ended run's
    // notification, delivered again before its own, is refused by the kernel
    // and changes nothing of the new parent's request. The refusal is the
    // old notification's: the new app's own call waits for its own verdict.
    await page.evaluate(() => { window.nativeNotifyPlan = (own) => {
      // Equal call numbers across different workers must still keep the
      // previous run's refusal away from the new app's own first call.
      window.replayedNotify = { ...window.firstNotify, call: own.call };
      return [window.replayedNotify, own];
    }; });
    await launchNative('proc_ipc_demo',/IPC 応答 · pong\n/);
    const second = await ipcLines();
    const resent = await page.evaluate((at) => window.nativeAppWorkers[at].notifies.map(n => [n.pid, n.call, n.callIndex]), before + 1);
    const stale = await page.evaluate(() => [window.replayedNotify.pid, window.replayedNotify.call, window.replayedNotify.callIndex]);
    assert.deepEqual(second.map(r => [r.signals, r.kernel_accepted, r.kernel_refused, r.receiver_acknowledged, r.receiver_adopted, r.reply]),
      [[1,0,1,0,0,null],[2,1,1,1,1,'pong'],[2,1,1,1,1,'pong']]);
    const again = second.at(-1);
    assert.equal(again.slot, done.slot);
    assert.equal(again.pid_generation, done.pid_generation + 1);
    assert.notEqual(again.request, done.request);
    assert.equal(again.boot, done.boot);
    assert.deepEqual(again.exit, {code:0, reaped:true, reaped_again:-2});
    assert.equal(await pongs(), 1);
    // Both first calls use the same call number and ordinal in this delivery.
    assert.deepEqual(resent.map(([pid]) => pid), [again.pid]);
    assert.equal(stale[0], done.pid);
    assert.notEqual(stale[0], again.pid);
    assert.equal(stale[1], resent[0][1]);
    assert.equal(stale[2], 1);
    assert.equal(resent[0][2], 1);
    // The new app received the verdict on its own notification, once: its
    // call returned success, and the line it printed says so.
    assert.deepEqual(again.app_returns, [0]);
    assert.deepEqual(await doorbells(), ['doorbell signals=1']);
    await page.evaluate(() => { delete window.nativeNotifyPlan; delete window.firstNotify; });
    results.proc_ipc = { generation: done.generation, boot: done.boot, runs: [first, second] };
    results.tests.push('stale-generation-notification-refused-and-new-request-untouched','stale-verdict-does-not-resume-the-new-run','original-native-process-mailbox-roundtrip');
  }
  const trace=JSON.parse(await page.locator('#native-trace').textContent());
  assert.equal(trace.schema,'kagiroi.trace_event.v1');
  assert.equal(trace.to,'retired'); assert(trace.pid>0);
  results.tests.push('diagnosticsos-process-lifecycle');
  await launchNative('busy_loop',/^(?:\[busy\] tick\n){4}\[busy\] exit\n$/);
  await select.selectOption('spin_nosyscall'); await run.click();
  await page.waitForFunction(()=>document.querySelector('#native-output').textContent==='[spin] start\n');
  await page.locator('#native-stop').click();
  await page.waitForFunction(()=>document.querySelector('#native-status').textContent==='停止しました。');
  await launchNative('hello_world',/^Hello from Kagiroi User Space!\n$/);
  assert(!fetched.some(path=>/\/(cpu\.wasm|linux\.wasm|kwemu-jit\.mjs|rootfs\.cpio)$/.test(path)));
  results.tests.push('native-guest-entry-hello-and-busy','windows-compat-native-app','terminate-noncooperative-wasm-and-restart','native-boot-without-linux-or-isa-translator');
  const payload='同じ Kagiroi の往復 '+crypto.randomUUID();
  const send=async text=>{
    await page.locator('#datagram-input').fill(text);
    await page.locator('#datagram-send').click();
    await page.locator('#datagram-send:enabled').waitFor({state:'attached'});
  };
  await select.selectOption('net_socket_v1_demo'); await run.click();
  await page.locator('#native-datagram:visible').waitFor();
  assert.equal(await page.locator('#datagram-destination').textContent(),'127.0.0.1:10002');
  await send(payload);
  await page.waitForFunction(value=>document.querySelector('#datagram-response').textContent===value,payload);
  await page.waitForFunction(()=>document.querySelector('#native-status').textContent==='終了コード 0');
  results.tests.push('native-networkos-private-four-page-echo-and-reap');
  for(const attempt of [0,1]){
    await select.selectOption('codex_app_server'); await run.click();
    await page.locator('#native-datagram:visible').waitFor();
    const current=JSON.parse(await page.locator('#native-trace').textContent()).pid;
    assert.notEqual(current,results.network_server_pid);
    results.network_server_pid=current;
    for(const query of ['health','version']) {
      await send(query);
      await page.waitForFunction(q=>{
        try{return JSON.parse(document.querySelector('#datagram-response').textContent).endpoint===q;} catch{return false;}
      },query);
      const reply=JSON.parse(await page.locator('#datagram-response').textContent());
      assert(reply.ok);assert.equal(reply.backend_transport_available,false);
      if(query==='version') assert.equal(reply.version,'kagiroi-codex-app-server-v2');
      if(attempt===0 && query==='health') {
        const viewport=page.viewportSize();
        await page.setViewportSize({width:390,height:844});
        assert(await page.evaluate(()=>document.documentElement.scrollWidth===document.documentElement.clientWidth));
        await page.setViewportSize(viewport);
      }
    }
    await page.locator('#native-stop').click();
    await page.locator('#native-datagram').waitFor({state:'hidden'});
  }
  results.tests.push('resident-native-app-server-request-reply','native-networkos-revoke-and-reopen');
  await select.selectOption('codex_app_server'); await run.click();
  await page.locator('#background-native:visible').click();
  await page.locator('#stop-resident:visible').waitFor();
  await launchNative('hello_world',/^Hello from Kagiroi User Space!\n$/);
  await send('version');
  await page.waitForFunction(()=>document.querySelector('#datagram-response').textContent.includes('kagiroi-codex-app-server-v2'));
  await select.selectOption('spin_nosyscall'); await run.click();
  await page.waitForFunction(()=>document.querySelector('#native-output').textContent==='[spin] start\n');
  await page.locator('#stop-resident').click();
  await page.locator('#native-datagram').waitFor({state:'hidden'});
  assert(await page.locator('#native-stop').isEnabled());
  await page.locator('#native-stop').click();
  await launchNative('hello_world',/^Hello from Kagiroi User Space!\n$/);
  const slices = await page.evaluate(async () => {
    const { bundleConfig } = await import('./assets.mjs');
    const { policy } = await bundleConfig('modules.json');
    const { instance } = await WebAssembly.instantiateStreaming(fetch('./system/wasm_policy_sched.wasm', {integrity:policy.integrity}));
    return [instance.exports.process_timeslice_ms(83),instance.exports.process_timeslice_ms(84)];
  });
  assert(slices[0] > 0 && slices[0] <= 1000); assert.equal(slices[1],0);
  results.tests.push('resident-service-and-separate-foreground-domain','stop-one-domain-without-stopping-the-other','shared-wasm-scheduler-pid-binding');
  await launchNative('endpoint_mmio_probe',/^$/,1);
  results.tests.push('device-probe-exits-without-mmio-authority');
  // The roster deliberately fetches *every* service, including the Linux
  // emulator. Keep that explicit diagnostic off the desktop's network trace.
  const verifier=await engine.launch();
  let roster;
  try {
    const inspector=await verifier.newPage();
    const inventoryUrl=new URL('./system.json',page.url()).href;
    const response=await inspector.goto(inventoryUrl);
    assert(response.ok() && inspector.url()===inventoryUrl);
    roster=await compileRoster(inspector);
  } finally {
    await verifier.close();
  }
  assert(roster.compiled && !roster.boot);
  assert(roster.targets.includes('kagiroi_kernel') && roster.targets.includes('orchestratoros_recovery'));
  assert.equal(new Set(roster.targets).size,roster.targets.length);
  results.compiled_targets=roster.targets;
  results.tests.push('browser-compiles-entire-guest-roster-with-integrity');
  await page.keyboard.press('F2');
  await page.getByRole('link',{name:'メモ',exact:true}).click();
  await page.getByLabel('作業メモ').fill(text);
  await page.locator('#generate').click();
  await status(page,'作成しました');
  await page.locator('#light').selectOption('ember');
  await page.locator('#save').click();
  await status(page,'第 1 版を保存');
  const getFrame = () => page.locator('#surface').evaluate(async c => Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', c.getContext('2d').getImageData(0,0,c.width,c.height).data))).join(','));
  const firstFrame = await getFrame();
  async function desktopNotes() {
    await page.keyboard.press('F2');
    await page.locator('#dawn-tab').click();
    // The card is compared pixel for pixel, so it is sampled at rest: a
    // visitor who asked for less motion gets no breathing dots or moving values.
    await page.emulateMedia({reducedMotion:'reduce'});
    const composition = await shell('shell show');
    assert.match(composition, /custom\.notes = Note summary/);
    assert.match(composition, /panels = notes, /);
    // A move of the layout that began before may still be on its way.
    await page.locator('#desktop-viewport[data-motion="rest"]').waitFor();
    // Sample the displayed side card, after its guest paint has reached the compositor.
    const image=(await page.screenshot({clip:{x:865,y:64,width:235,height:120}})).toString('base64');
    await page.emulateMedia({reducedMotion:'no-preference'});
    await page.keyboard.press('F2');
    await page.locator('#notes-tab').click();
    return image;
  }
  const desktopBefore = await desktopNotes();
  assert.equal(await page.locator('#metrics').textContent(),`2 行・${[...text].length} 文字・未完了 1 件`);
  await page.locator('#note').fill(text+'\n- [ ] 変更');
  await page.waitForFunction(()=>document.querySelector('#metrics').textContent.endsWith('未完了 2 件'));
  assert.notEqual(await getFrame(),firstFrame);
  assert.notEqual(await desktopNotes(), desktopBefore);
  results.tests.push('generated-note-panel-runs-on-native-dawn-desktop');
  results.tests.push('program-output-changes-visible-frame');
  await page.locator('#side').selectOption('left');
  await page.locator('#note').fill(text+'\n- [ ] 変更');
  await page.locator('#save').click();
  await status(page,'第 2 版を保存');
  assert.notEqual(firstFrame,await getFrame());
  const downloadEvent = page.waitForEvent('download');
  await page.locator('#export').click();
  const file = await (await downloadEvent).path();
  const exported = JSON.parse(await readFile(file,'utf8'));
  assert.equal(exported.workspace.task.kind,'summary');
  assert.ok(WebAssembly.validate(Buffer.from(exported.files['notes.wasm.hex'],'hex')));
  results.tests.push('native-renderer-panel-change','document-layout-commit','export-panel-module');

  const second=await context.newPage();
  await open(second);
  assert.equal(await second.locator('#note').getAttribute('readonly'),'');
  assert.ok(await second.locator('#save').isDisabled());
  await second.close();
  results.tests.push('second-tab-writer-fence');

  await context.close();
  page = await launch();
  context.on('request',req=>fetched.push(new URL(req.url()).pathname));
  t = performance.now();
  await open(page);
  results.revisit_ms = Math.round(performance.now()-t);
  assert.equal(await page.locator('#note').inputValue(),text+'\n- [ ] 変更');
  assert.equal(await page.locator('#side').inputValue(),'left');
  assert.equal(await page.locator('#light').inputValue(),'ember');
  await page.locator('#restore').click();
  await status(page,'第 3 版');
  assert.equal(await page.locator('#note').inputValue(),text);
  assert.equal(await page.locator('#side').inputValue(),'right');
  assert.equal(await getFrame(),firstFrame);
  assert.equal(await desktopNotes(), desktopBefore);
  results.tests.push('fresh-browser-restore','previous-version-restores-frame');

  await page.locator('#note').fill('- [x] done\n- [X] done too\n- [ ] open');
  await page.locator('#request').fill('完了率と未完了数を表示するパネルを作って、画面の左側に置いて');
  await page.locator('#generate').click();
  await page.waitForFunction(()=>document.querySelector('#metrics').textContent==='完了率 66%・未完了数 1');
  assert.equal(await page.locator('#side').inputValue(),'left');
  await page.locator('#save').click(); await status(page,'第 4 版');
  const metricDownload=page.waitForEvent('download');
  await page.locator('#export').click();
  const metricsBundle=JSON.parse(await readFile(await (await metricDownload).path(),'utf8'));
  assert.deepEqual(metricsBundle.workspace.task.fields,[4,2]);
  assert.notEqual(metricsBundle.files['notes.wasm.hex'],exported.files['notes.wasm.hex']);
  const {instance:metricProgram}=await WebAssembly.instantiate(Buffer.from(metricsBundle.files['notes.wasm.hex'],'hex'),{shell:{value:i=>[0n,0n,1n,3n][i]}});
  assert.equal(metricProgram.exports.panel_value(0),75n);
  assert.equal(metricProgram.exports.panel_value(1),1n);
  await page.reload(); await open(page);
  assert.equal(await page.locator('#metrics').textContent(),'完了率 66%・未完了数 1');
  await page.locator('#note').fill('no checklist');
  await page.waitForFunction(()=>document.querySelector('#metrics').textContent==='完了率 0%・未完了数 0');
  await page.locator('#restore').click();
  await page.locator('#protect-note').getByText('下書きを残して復元').click();
  await status(page,'第 5 版');
  assert.equal(await page.locator('#note').inputValue(),text);
  const protectedDraft=await page.evaluate(async()=>{
    const read=req=>new Promise((ok,fail)=>{req.onsuccess=()=>ok(req.result);req.onerror=()=>fail(req.error);});
    const db=await read(indexedDB.open('kagiroi-dawn-notes-v1'));
    try {
      const store=db.transaction('workspace').objectStore('workspace');
      const [active,catalog]=await Promise.all([read(store.get('active')),read(store.get('documents.v1'))]);
      return [active.revision,active.current.note,catalog.others[0].current.note];
    } finally { db.close(); }
  });
  assert.deepEqual(protectedDraft,[5,text,'no checklist']);
  assert.equal(await getFrame(),firstFrame);
  results.tests.push('request-compiles-distinct-portable-wasm','generated-program-cold-reopen-and-restore');
  await page.locator('#file').setInputFiles({name:'dawn.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(exported))});
  await status(page,'読み込みました');
  assert.equal(await page.locator('#side').inputValue(),'left');
  exported.files['note.txt']='invalid';
  await page.locator('#file').setInputFiles({name:'invalid.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(exported))});
  await status(page,'一致しません');
  await page.locator('#stop').click();
  await status(page,'停止しました');
  await page.waitForFunction(()=>document.querySelector('#save').disabled);
  // A stopped editor may still allow copying the unsaved text. Wait for
  // the deliberate full reload before inspecting the reopened document.
  const acceptDiscard=dialog=>dialog.type()==='beforeunload' ? dialog.accept() : dialog.dismiss();
  page.on('dialog',acceptDiscard);
  try {
    await Promise.all([page.waitForEvent('domcontentloaded'),page.locator('#stop').click()]);
  } finally { page.off('dialog',acceptDiscard); }
  await page.locator('#note:enabled').waitFor();
  assert.equal(await page.locator('#note').inputValue(),text);
  results.tests.push('import-roundtrip','reject-inconsistent-import','stop-reopen-discards-unsaved');
  // A damaged primary must stop. Only the explicit action starts the
  // recovery image with a fresh kernel and the existing saved workspace.
  // Deliver the damaged response over the network. A previously verified
  // immutable cache entry is valid and would not exercise rejection.
  await page.addInitScript(()=>{
    const fetchNetwork=window.fetch.bind(window);
    window.fetch=(request,options)=>fetchNetwork(request,{...options,cache:'reload'});
  });
  const damaged = route => route.fulfill({contentType:'application/wasm',body:'corrupt'});
  const normalImage = /\/orchestrator\.wasm(?:\.pack)?$/;
  const recoveryImage = /\/system\/orchestratoros_recovery\.wasm(?:\.pack)?$/;
  await page.route(normalImage, damaged);
  await page.reload();
  await page.locator('#boot-choice:visible').waitFor();
  assert(await page.locator('#desktop-line').isDisabled());
  const recoveryFetch = page.waitForResponse(r => recoveryImage.test(new URL(r.url()).pathname));
  await page.locator('#boot-choice').click();
  assert((await recoveryFetch).ok());
  await page.locator('#desktop-line:enabled').waitFor();
  {
    const record = JSON.parse(await page.locator('#boot-record').textContent());
    assert.deepEqual([record.page.mode, record.operable, record.failed_stage, record.steps[0].step, record.steps.filter(step => step.step === 'started').length],
      ['recovery', true, null, 'handover', 6]);
    results.recovery_boot_record = record;
    results.tests.push('recovery-boot-takes-the-same-handover');
  }
  assert.match(await shell('shell show'), /light = aurora/);
  await page.keyboard.press('F2');
  await page.locator('#notes-tab').click();
  assert.equal(await page.locator('#note').inputValue(), text);
  assert.equal(await getFrame(),firstFrame);
  await page.route(recoveryImage, damaged);
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#stop').textContent === '開き直す');
  assert(await page.locator('#open').isDisabled());
  await page.unroute(normalImage, damaged);
  await page.locator('#boot-choice').click();
  await page.locator('#desktop-line:enabled').waitFor();
  results.tests.push('explicit-recovery-boots-native-supervisor-with-saved-state','reject-damaged-recovery-and-return-to-primary');
  await shell('shell custom notes My panel | Clients: wayland_clients');
  await shell('shell save');
  await page.reload();await page.locator('#desktop-line:enabled').waitFor();
  assert.match(await shell('shell show'),/custom\.notes = My panel/);
  await page.keyboard.press('F2');
  await page.locator('#notes-tab').click();
  assert.equal(await page.locator('#note').inputValue(),text);
  await page.locator('#panel-placement:visible').waitFor();
  results.tests.push('user-panel-name-conflict-preserves-desktop-and-document');
  // A service that does not start. The stage is shown, Dawn is not reported
  // operable, and the workers, units and waits made until then are gone.
  await page.route('**/display.mjs', route => route.fulfill({contentType:'text/javascript', body:"throw new Error('injected display failure');"}));
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#stop').textContent === '開き直す');
  {
    const record = JSON.parse(await page.locator('#boot-record').textContent());
    assert.deepEqual(record.steps.map(step => step.step + ':' + (step.service ?? step.first_unit)),
      ['handover:1','requested:storage','started:storage','requested:display.core','failed:display.core']);
    assert.deepEqual([record.failed_stage, record.operable, record.units_live, record.replies_pending], ['display.core', false, 0, 0]);
    assert.deepEqual([record.page.workers_created, record.page.workers_live], [['storage','display'], 0]);
    // What existed when the start failed: both workers, both units, and the wait on the display's answer.
    assert.deepEqual(record.page.reclaimed, {workers:2, units:2, waits:1});
    assert.match(record.page.halted, /^display\.core を起動できません/);
    assert.match(await page.locator('#desktop-status').textContent(), /^display\.core を起動できません/);
    assert(await page.locator('#desktop-line').isDisabled());
    assert(await page.locator('#native-run').isDisabled());
    assert(!(await page.locator('#dawn-desktop').evaluate(node => node.classList.contains('interactive'))));
    if (engine === chromium) {
      for (let waited = 0; page.workers().length && waited < 20; waited++) await page.waitForTimeout(100);
      assert.deepEqual(page.workers().map(worker => worker.url()), []);
    }
    results.boot_failure_record = record;
    results.tests.push('failed-service-start-names-the-stage-and-reclaims-workers-units-and-waits');
  }
  await page.unroute('**/display.mjs');
  // The session's first client opens its socket, so the session answers its
  // start, and then cannot show its window. That is not a service that did
  // not start: the record names the stage after it, Dawn is not reported
  // operable, and what was made until then is gone.
  await page.evaluate(() => sessionStorage.setItem('test-first-window', 'fail'));
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#stop').textContent === '開き直す');
  await page.evaluate(() => sessionStorage.removeItem('test-first-window'));
  {
    const record = JSON.parse(await page.locator('#boot-record').textContent());
    assert.deepEqual(bootTrace(record), ['handover:1','requested:storage','started:storage','requested:display.core','started:display.core',
      'requested:display.interactive','storage_mounted','started:display.interactive',
      'requested:wayland.session','session_client:wayland_probe_xdg_toplevel','started:wayland.session','session_client_ended:256','failed:wayland.session.first_window']);
    const failed = record.steps.at(-1), client = record.steps.find(step => step.step === 'session_client');
    assert.deepEqual([failed.unit, failed.window_mapped, failed.outcome], [client.unit, false, 256]);
    assert.deepEqual([record.failed_stage, record.operable, record.units_live, record.replies_pending], ['wayland.session.first_window', false, 0, 0]);
    assert.deepEqual([record.page.workers_created, record.page.workers_live], [['storage','display'], 0]);
    results.first_window_failure_reclaimed = record.page.reclaimed;
    // The two service workers and the four units asked for until then.
    assert.deepEqual([record.page.reclaimed.workers, record.page.reclaimed.units], [2, 4]);
    assert.match(record.page.halted, /^wayland\.session\.first_window を完了できません: Wayland ウィンドウを起動できません。終了コード 256/);
    assert.match(await page.locator('#desktop-status').textContent(), /^wayland\.session\.first_window を完了できません/);
    assert(await page.locator('#desktop-line').isDisabled());
    assert(await page.locator('#native-run').isDisabled());
    assert(!(await page.locator('#dawn-desktop').evaluate(node => node.classList.contains('interactive'))));
    if (engine === chromium) {
      for (let waited = 0; page.workers().length && waited < 20; waited++) await page.waitForTimeout(100);
      assert.deepEqual(page.workers().map(worker => worker.url()), []);
    }
    results.first_window_failure_record = record;
    results.tests.push('first-window-failure-after-the-session-started-names-its-stage-and-reclaims');
  }
  await page.reload();await page.locator('#desktop-line:enabled').waitFor();
  // A previous read took the kernel's single-use exit status. A mapped
  // window still fails its boot stage when this caller cannot confirm reaping.
  await page.addInitScript(() => {
    if (sessionStorage.getItem('test-first-window') !== 'consumed-outcome') return;
    const instantiate = WebAssembly.instantiate.bind(WebAssembly);
    WebAssembly.instantiate = async (...args) => {
      const instance = await instantiate(...args);
      const kernel = instance.exports;
      if (!kernel?.domain_reap) return instance;
      let consumed = false;
      return {exports: {...kernel, domain_reap(pid) {
        const outcome = kernel.domain_reap(pid);
        if (consumed || outcome !== 0) return outcome;
        consumed = true;
        return kernel.domain_reap(pid);
      }}};
    };
  });
  await page.evaluate(() => sessionStorage.setItem('test-first-window', 'consumed-outcome'));
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#stop').textContent === '開き直す');
  {
    const record = JSON.parse(await page.locator('#boot-record').textContent());
    const client = record.steps.find(step => step.step === 'session_client');
    const end = record.steps.find(step => step.step === 'session_client_ended');
    const failed = record.steps.at(-1);
    assert.deepEqual([end.unit,end.outcome], [client.unit,256]);
    assert.deepEqual([record.failed_stage,failed.stage,failed.unit,failed.window_mapped,failed.outcome],
      ['wayland.session.first_window','wayland.session.first_window',client.unit,true,256]);
    assert.deepEqual([record.operable,record.units_live,record.replies_pending,record.page.workers_live], [false,0,0,0]);
    results.unconfirmed_client_exit_record = record;
    results.tests.push('first-window-fails-when-its-successful-exit-cannot-be-reaped');
  }
  await page.evaluate(() => sessionStorage.removeItem('test-first-window'));
  await page.reload();await page.locator('#desktop-line:enabled').waitFor();
  // Even valid JSON with valid individual Wasm digests belongs to one bundle.
  await page.route('**/modules.json', async route => {
    const previous = await route.fetch();
    await route.fulfill({response:previous,body:(await previous.text()) + ' '});
  });
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#stop').textContent === '開き直す');
  assert(await page.locator('#desktop-line').isDisabled());
  await page.unroute('**/modules.json');
  results.tests.push('reject-manifest-from-another-generation');
  await page.route('**/orch_topology.toml', route => route.fulfill({body:'corrupt'}));
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#stop').textContent === '開き直す');
  assert(await page.locator('#save').isDisabled());
  assert(await page.locator('#open').isDisabled());
  results.tests.push('reject-changed-boot-topology');
  // Nothing in this run opens the Linux terminal: neither kind of bundle
  // fetched the emulator, the translator or the root filesystem for it.
  assert(!fetched.some(path=>/\/(cpu\.wasm|linux\.wasm|kwemu-jit\.mjs|rootfs\.cpio)/.test(path)));
  results.tests.push('no-linux-userland-fetched-without-the-terminal');
  console.log(JSON.stringify(results,null,2));
} finally {
  await context?.close();
  await rm(profile,{recursive:true,force:true});
}
