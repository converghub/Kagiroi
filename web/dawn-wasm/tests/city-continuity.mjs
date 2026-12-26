// Chromium CDP tests composition in the actual textarea, not the OS candidate
// window. One tab, one guest UDP process. No login, remote AI or saved note.
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';
import { chromium } from 'playwright';

const result = {
  role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false,
  scope: 'chromium-cdp-composition-and-tab-local-udp', physical_ime_verified: false,
  completed: false, steps: []
};

// Observe the actual Worker boundary without replacing an application, frame,
// or reply. Keep only the test note and the public health result, never tokens.
function observeWorkers() {
  const witness = window.cityContinuity = {
    services: [], display: [], writes: 0, switches: [], edits: [], frames: []
  };
  const decoder = new TextDecoder();
  window.Worker = class extends Worker {
    constructor(url, options) {
      super(url, options);
      const path = new URL(url, document.baseURI).pathname;
      const post = this.postMessage.bind(this);
      const terminate = this.terminate.bind(this);
      if (path.endsWith('/native-worker.mjs')) {
        let service;
        this.postMessage = (m, ...args) => {
          if (m.network) {
            service = { pid: m.pid, starts: 0, binds: [], sent: [], replies: [], failures: [], stops: 0 };
            witness.services.push(service);
          }
          if (service && m.type === 'datagram')
            service.sent.push({ at: performance.now(), health: decoder.decode(m.bytes) === 'health' });
          return post(m, ...args);
        };
        this.addEventListener('message', ({data: m}) => {
          if (!service) return;
          if (m.type === 'started') service.starts++;
          if (m.type === 'datagram-bound')
            service.binds.push({ port:m.port, pages:m.pages, delegated:m.delegated });
          if (m.type === 'datagram-reply') {
            let answer;
            try { answer = JSON.parse(decoder.decode(m.bytes)); }
            catch { service.failures.push('malformed'); return; }
            service.replies.push({
              at: performance.now(), signals: m.signals,
              health: answer.ok === true && answer.status === 'ok' &&
                answer.health_check_passed === true && answer.endpoint === 'health' &&
                answer.schema === 'kagiroi.codex_app_server.response.v2' &&
                answer.backend_transport_available === false &&
                answer.product_messaging === false && answer.fresh_backend_response === false
            });
          }
          if (['exit', 'error', 'datagram-denied'].includes(m.type)) service.failures.push(m.type);
        });
        this.terminate = () => { if (service) service.stops++; return terminate(); };
      }
      if (path.endsWith('/display.mjs')) {
        const display = { stops: 0 };
        witness.display.push(display);
        this.terminate = () => { display.stops++; return terminate(); };
        this.postMessage = (m, ...args) => {
          if (m.op === 'save' || m.op === 'restore') witness.writes++;
          if (m.op === 'note-switch') witness.switches.push({plan:m.plan, arm:m.arm});
          if (witness.switches.length && m.op === 'edit')
            witness.edits.push({id:m.id, seq:m.sequence, composing:m.composing, note:m.note, at:performance.now()});
          return post(m, ...args);
        };
        this.addEventListener('message', ({data:m}) => {
          // Only replies to edits. The page also stores the unsaved draft.
          if (witness.edits.some(e => e.id === m.id) && (m.sequence !== undefined || m.state || m.transition))
            witness.frames.push({
              id:m.id, seq:m.sequence, note:m.state?.note, revision:m.revision, active:m.active,
              transition:m.transition ?? null, at:performance.now()
            });
        });
      }
    }
  };
}

async function tab(page, name) {
  await page.keyboard.press('F2');
  await page.locator('#' + name + '-tab').click();
  await page.waitForFunction(name => location.hash === '#' + name, name);
}

async function checkService(page, replies, retired = false) {
  const { services, trace, shown } = await page.evaluate(() => ({
    services: cityContinuity.services,
    trace: JSON.parse(document.querySelector('#native-trace').textContent),
    shown: !document.querySelector('#native-datagram').hidden && !document.querySelector('#stop-resident').hidden
  }));
  assert.equal(services.length, 1);
  const [s] = services;
  assert(s.pid > 0);
  assert.equal(trace.pid, s.pid);
  assert.equal(trace.subsystem, 'app_lifecycle');
  assert.equal(trace.to, retired ? 'retired' : 'running');
  assert.equal(shown, !retired);
  assert.equal(s.starts, 1);
  assert.equal(s.stops, Number(retired));
  assert.deepEqual(s.failures, []);
  assert.deepEqual(s.binds, [{port:12080, pages:4, delegated:4}]);
  assert.equal(s.sent.length, replies);
  assert.equal(s.replies.length, replies);
  for (let i = 0; i < replies; ++i) {
    assert(s.sent[i].health && s.replies[i].health);
    assert(s.sent[i].at <= s.replies[i].at);
    assert(s.replies[i].signals > (s.replies[i-1]?.signals ?? 0));
    if (i) assert(s.replies[i-1].at <= s.sent[i].at);
  }
  return s;
}

async function health(page, count, alreadySent = false) {
  if (!alreadySent) await page.evaluate(() => {
    // Submitting this real form without focusing it keeps the IME session open.
    if (document.querySelector('#datagram-send').disabled) throw Error('Previous request still pending');
    document.querySelector('#native-datagram').requestSubmit();
  });
  await page.waitForFunction(n => cityContinuity.services[0]?.replies.length >= n &&
    !document.querySelector('#datagram-send').disabled, count);
  const response = JSON.parse(await page.locator('#datagram-response').textContent());
  assert.equal(response.endpoint, 'health');
  assert.equal(response.health_check_passed, true);
  assert.equal(response.backend_transport_available, false);
  assert.equal(response.product_messaging, false);
  return checkService(page, count);
}

async function startService(page) {
  await tab(page, 'native');
  await page.locator('#native-program').selectOption('codex_app_server');
  await page.locator('#native-run').click();
  await page.waitForFunction(() => !document.querySelector('#native-datagram').hidden ||
    cityContinuity.services.some(s => s.stops || s.failures.length));
  assert.equal(await page.locator('#datagram-destination').textContent(), '127.0.0.1:12080');
  await page.locator('#background-native').click();
  await page.locator('#stop-resident').waitFor();
  await page.locator('#datagram-input').fill('health');
  await page.locator('#datagram-send').click();
  const service = await health(page, 1, true);
  result.udp = { application:'codex_app_server', pid:service.pid, port:12080, external_backend:false };
}

async function stopService(page) {
  await tab(page, 'native');
  await page.locator('#stop-resident').click();
  await page.locator('#native-datagram').waitFor({ state:'hidden' });
  const service = await checkService(page, 4, true);
  Object.assign(result.udp, {
    sent: service.sent.length, responses:service.replies.length, retired:true,
    roundTripMs:service.replies.map(({at},i) => +(at - service.sent[i].at).toFixed(2))
  });
}

async function noSavedNote(page) {
  const empty = await page.evaluate(async () => {
    const read = req => new Promise((resolve, reject) => {
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    const db = await read(indexedDB.open('kagiroi-dawn-notes-v1'));
    try {
      return (await read(db.transaction('workspace').objectStore('workspace').count('active'))) === 0;
    } finally { db.close(); }
  });
  assert(empty, 'Unexpected saved document');
}

async function savedNote(page) {
  return page.evaluate(async () => {
    const read = req => new Promise((resolve,reject) => {
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    const db = await read(indexedDB.open('kagiroi-dawn-notes-v1'));
    try { return await read(db.transaction('workspace').objectStore('workspace').get('active')); }
    finally { db.close(); }
  });
}

async function localContext(browser,entry,options = {}) {
  assert.equal(entry.origin, 'http://127.0.0.1:' + entry.port);
  assert.match(entry.pathname,/^\/[0-9a-f]{64}\/$/);
  const context = await browser.newContext({...options, locale:'ja-JP', reducedMotion:'reduce',
    serviceWorkers:'block', acceptDownloads:false});
  await context.route('**/*', route => {
    const request = route.request();
    if (new URL(request.url()).origin === entry.origin && ['GET','HEAD'].includes(request.method()))
      return route.continue();
    result.outside++; return route.abort();
  });
  await context.routeWebSocket('**/*', socket => { result.outside++; return socket.close(); });
  return context;
}

const first = '最初の文・つづき', draft = '最初の!文・つづき', final = '最初の!更新文・つづき';
const panel = '文字数を表示するパネルを作って';
async function prepare(page, sample = null) {
  await tab(page, 'notes');
  await noSavedNote(page);
  await page.locator('#request').fill(panel);
  await page.locator('#generate').click();
  await page.waitForFunction(() => document.querySelector('#metrics').textContent === '文字数 0');
  const note = page.locator('#note');
  await note.click();
  if (sample) {
    await sample.before?.();
    for (const part of sample.parts) {
      await page.keyboard.insertText(part);
      if (sample.pause) await page.waitForTimeout(sample.pause);
    }
  } else {
    await page.keyboard.insertText(first);
    await note.evaluate(node => node.setSelectionRange(3,3));
    await page.keyboard.type('!');
  }
  const expected = sample ? sample.parts.join('') : draft;
  await page.waitForFunction(n => document.querySelector('#metrics').textContent === '文字数 ' + n, expected.length);
  await page.evaluate(() => {
    // Retain identities separately from the event log, not serialized copies.
    const panes = ['#note', '#surface', '#tool-window', '#dawn-desktop', '#native-datagram'];
    const nodes = panes.map(selector => document.querySelector(selector));
    window.originalPanes = () => nodes.every((node,i) => node && node.isConnected &&
      document.querySelector(panes[i]) === node);
  });
}

async function armCity(page, invite=false) {
  await tab(page, 'city');
  // Entering from the desktop starts on the map with the side panel closed.
  await page.locator('#city-menu[aria-expanded="false"]').click();
  const action = name => page.locator('#city-root button[data-do="' + name + '"]');
  if (invite) {
    await page.locator('#city-tabs [data-do="to-people"]').click();
    await page.getByRole('button',{name:'シオとコハクを招く'}).click();
    await page.locator('#city-tabs [data-do="to-quest"]').click();
  }
  for (const name of ['survey','consult','compare','arm']) {
    result.current = name;
    // A refused comparison is a failed prerequisite. Do not install an
    // unmeasured plan from JavaScript or silently reroll an unfavorable run.
    await action(name).click({timeout: 45000});
  }
  await page.waitForFunction(() => location.hash === '#notes' &&
    document.querySelector('#exchange-report').dataset.phase === 'armed');
  const switches = await page.evaluate(() => cityContinuity.switches);
  assert.equal(switches.length, 1);
  assert.equal(switches[0].arm, true);
  assert([1,2,3].includes(switches[0].plan));
  result.plan = switches[0].plan;
  await page.locator('#note').focus();
  await page.evaluate(() => {
    const state = cityContinuity, note = document.querySelector('#note');
    state.events = [];
    state.acks = [];
    state.focusLost = 0;
    note.addEventListener('blur', () => state.focusLost++);
    for (const kind of ['compositionstart','compositionupdate','compositionend','beforeinput','input']) {
      note.addEventListener(kind, e => state.events.push({
        at: performance.now(), kind, trusted:e.isTrusted, composing:e.isComposing, type:e.inputType,
        text:note.value, selection:[note.selectionStart,note.selectionEnd]
      }), true);
    }
    const report = document.querySelector('#exchange-report');
    new MutationObserver(() => {
      if (Number(report.dataset.acknowledged) > state.acks.length)
        state.acks.push({ at:performance.now(), n:Number(report.dataset.acknowledged) });
    }).observe(report, { attributes:true, attributeFilter:['data-acknowledged'] });
    // Put one actual send on the same input that starts the exchange.
    // Use capture after our input timestamp and before the app's bubble
    // handler. A trusted event can drain a Promise microtask between listeners.
    // Do not focus the form, fabricate a reply or retry it at recovery.
    note.addEventListener('input', () => document.querySelector('#native-datagram').requestSubmit(),
      { once:true, capture:true });
  });
}

// Independent full render of this test document through DisplayOS's original
// entry point. Compare the actual composited canvas, including unchanged areas.
async function comparePixels({expected, panel}) {
  const {bootModules} = await import('./boot-modules.mjs');
  const {initial, createTask, composition} = await import('./workspace.mjs');
  const {display,manifest} = await bootModules;
  const {exports:api} = await WebAssembly.instantiate(display);
  const state = {...initial(), ...createTask(panel), note:expected};
  const ptr = api.input_buffer();
  new Uint8Array(api.memory.buffer, ptr, 1).set([1]); // character-count program
  const size = api.compile_note_panel(1);
  if (!size || !api.load_panel(size)) throw Error('Reference panel did not load');
  const encoder = new TextEncoder();
  const config = encoder.encode(composition(state)), note = encoder.encode(expected);
  const input = new Uint8Array(api.memory.buffer,ptr,8192);
  input.set(config);
  input.set(note,config.length);
  let base = api.render(config.length,note.length);
  if (api.ui_outline_needed()) {
    // Match the live worker's verified Japanese glyphs instead of comparing
    // against the temporary fallback used while its font is loading.
    if (!window.cityOutlineBytes) {
      const response = await fetch('./fonts/NotoSansJP-Regular.otf',
        {integrity:manifest.outline.integrity, redirect:'error'});
      if (!response.ok) throw Error('Reference font request failed');
      window.cityOutlineBytes = new Uint8Array(await response.arrayBuffer());
    }
    const bytes = window.cityOutlineBytes;
    if (bytes.length !== manifest.outline.size) throw Error('Reference font size');
    const dest = api.ui_outline_buffer(bytes.length);
    if (!dest) throw Error('Reference font buffer');
    new Uint8Array(api.memory.buffer,dest,bytes.length).set(bytes);
    if (!api.ui_outline_install()) throw Error('Reference font install');
    base = api.render(config.length,note.length);
  }
  if (!base) throw Error('Reference render failed');
  const canvas = document.querySelector('#surface');
  if (canvas.width !== 1024 || canvas.height !== 576) throw Error('Unexpected surface dimensions');
  const frame = canvas.getContext('2d').getImageData(0,0,1024,576).data;
  const full = new Uint8ClampedArray(api.memory.buffer,base,frame.length);
  let mismatches = 0;
  for (let i = 0; i < frame.length; ++i) if (full[i] !== frame[i]) mismatches++;
  return mismatches;
}

async function checkpoint(page, phase, n, expected, selection, type) {
  if (n) await page.waitForFunction(n => {
    const c = document.querySelector('#exchange-report').dataset;
    return Number(c.received) >= n && c.pending === '0';
  }, n);
  const snapshot = await page.evaluate(converting => {
    const input = document.querySelector('#note'), report = document.querySelector('#exchange-report');
    return {
      same:originalPanes(), editable:document.activeElement === input && !input.readOnly &&
        !input.disabled && document.querySelector('#save').disabled === converting && location.hash === '#notes',
      text:input.value, selection:[input.selectionStart,input.selectionEnd], rect:input.style.cssText,
      metrics:document.querySelector('#metrics').textContent, data:{...report.dataset},
      shown:report.checkVisibility() && input.checkVisibility(),
      plan:document.querySelector('#surface').dataset.plan, witness:cityContinuity
    };
  }, n === 1 || n === 2); // an unfinished conversion cannot be saved
  const {data, witness:w} = snapshot;
  assert(snapshot.same && snapshot.editable && snapshot.shown);
  assert.equal(snapshot.text, expected);
  assert.deepEqual(snapshot.selection, selection);
  assert.equal(snapshot.metrics, '文字数 ' + expected.length);
  assert.equal(snapshot.plan, String(n ? result.plan : 0));
  assert.equal(data.phase,phase);
  for (const key of ['received','acknowledged']) assert.equal(data[key],String(n));
  for (const key of ['pending','duplicates','malformed']) assert.equal(data[key],'0');
  const inputs = w.events.filter(e => e.kind === 'input');
  const before = w.events.filter(e => e.kind === 'beforeinput');
  for (const list of [inputs,before,w.edits,w.frames,w.acks]) assert.equal(list.length,n);
  assert.equal(w.focusLost,0);
  assert.equal(w.writes,0);
  assert.deepEqual(w.display,[{stops:0}]);
  assert.deepEqual(w.switches,[{plan:result.plan,arm:true}]);
  assert.equal(w.events.filter(e => e.kind === 'compositionstart').length, Number(n > 0));
  assert.equal(w.events.filter(e => e.kind === 'compositionend').length, Number(n >= 3));
  const peak = Number(data.peak);
  assert(Number.isFinite(peak));
  let observedMs = 0;
  if (!n) assert.equal(peak,0);
  else {
    const input = inputs.at(-1), edit = w.edits.at(-1), reply = w.frames.at(-1), ack = w.acks.at(-1);
    assert(input.trusted && before.at(-1).trusted);
    assert.equal(input.type,type);
    assert.equal(before.at(-1).type,type);
    assert.equal(input.composing, n <= 3);
    assert.equal(edit.composing, input.composing);
    assert.deepEqual(input.selection, selection);
    for (const text of [input.text,edit.note,reply.note]) assert.equal(text,expected);
    assert.equal(edit.id,reply.id);
    assert.equal(edit.seq,n);
    assert.equal(reply.seq,n);
    assert.equal(ack.n,n);
    assert.equal(reply.revision,0);
    assert.equal(reply.active,result.plan);
    assert(input.at <= edit.at && edit.at <= reply.at && reply.at <= ack.at);
    observedMs = ack.at - input.at;
    if (n <= 2) {
      const transition = reply.transition;
      assert.equal(transition.event,phase);
      assert.equal(transition.prior,n === 1 ? 0 : result.plan);
      assert.equal(transition.active,result.plan);
      if (n === 2) assert.equal(transition.reason,'描画の相違');
      assert(Number.isFinite(transition.ms) && transition.ms >= 0);
      const lower = Math.max(...w.frames.map((v,i) => v.at - w.edits[i].at));
      const upper = Math.max(...w.acks.map((v,i) => v.at - inputs[i].at));
      assert(peak > 0 && peak >= lower - 0.1 && peak <= upper + 0.1, 'Reported time not bounded by measured events');
    } else {
      assert.equal(reply.transition,null);
      assert.equal(peak,result.steps[2].peakMs);
    }
  }
  assert.equal(await page.evaluate(comparePixels,{expected,panel}),0,'Surface differs from full render');
  result.steps.push({n,phase,selection,characters:expected.length,peakMs:peak,
    inputToAckMs:+observedMs.toFixed(2),pixelsCompared:1024*576});
  return snapshot.rect;
}

async function exchange(page,context) {
  const cdp = await context.newCDPSession(page);
  try {
    const rect = await checkpoint(page,'armed',0,draft,[4,4]);
    const verify = async (...args) => assert.equal(await checkpoint(page,...args),rect);
    result.current = 'switched';
    await cdp.send('Input.imeSetComposition',{text:'こうしん',selectionStart:1,selectionEnd:3});
    await verify('switched',1,'最初の!こうしん文・つづき',[5,7],'insertCompositionText');
    const s = await health(page,2,true);
    const {events,edits,frames} = await page.evaluate(() => cityContinuity);
    assert(s.sent[1].at >= events.find(e => e.kind === 'input').at);
    assert(s.sent[1].at <= edits[0].at);
    result.udp.sentDuringInput = true;
    result.udp.replyAfterSwitchFrame = s.replies[1].at >= frames[0].at;
    result.current = 'recovered';
    await cdp.send('Input.imeSetComposition',{text:'更新',selectionStart:0,selectionEnd:2});
    await verify('recovered',2,final,[4,6],'insertCompositionText');
    await health(page,3);
    result.current = 'commit';
    await cdp.send('Input.insertText',{text:'更新'});
    await verify('recovered',3,final,[6,6],'insertCompositionText');
    const mod = process.platform === 'darwin' ? 'Meta' : 'Control';
    for (const [n,key,value,selection] of [
      [4,'z',draft,[4,8]], [5,'z',first,[3,3]],
      [6,'Shift+z',draft,[4,4]], [7,'Shift+z',final,[6,6]]
    ]) {
      result.current = 'history-' + n;
      await page.keyboard.press(mod + '+' + key);
      await verify('recovered',n,value,selection,key === 'z' ? 'historyUndo' : 'historyRedo');
    }
    await noSavedNote(page);
    await health(page,4);
    result.unsaved = true;
  } finally { await cdp.detach(); }
}

async function main() {
  const url = new URL(process.argv[2]);
  assert(['http:','https:'].includes(url.protocol) &&
    ['localhost','127.0.0.1','[::1]'].includes(url.hostname) && !url.username && !url.password && !url.search,
    'Pass a loopback URL of the packaged Dawn lite generation');
  url.hash = 'dawn';
  const browser = await chromium.launch({channel:'chromium'});
  try {
    const context = await browser.newContext({
      viewport:{width:1280,height:900}, reducedMotion:'reduce', serviceWorkers:'block', acceptDownloads:false
    });
    let blocked = 0;
    await context.route('**/*', async route => {
      const req = route.request();
      if (new URL(req.url()).origin === url.origin && ['GET','HEAD'].includes(req.method()))
        return route.continue();
      blocked++;
      await route.abort();
    });
    await context.routeWebSocket('**/*', socket => { blocked++; return socket.close(); });
    await context.addInitScript(observeWorkers);
    const page = await context.newPage();
    page.setDefaultTimeout(15000);
    const errors = [];
    page.on('pageerror', err => errors.push(err.name));
    result.current = 'boot';
    await page.goto(url.href,{timeout:45000});
    await page.locator('#desktop-line:enabled').waitFor({state:'attached',timeout:45000});
    const boot = JSON.parse(await page.locator('#boot-record').textContent());
    assert(boot.operable && boot.page.kernel_boot && boot.page.mode === 'normal');
    assert.match(boot.page.generation,/^[0-9a-f]{64}$/);
    assert(new URL(page.url()).pathname.split('/').includes(boot.page.generation));
    result.generation = boot.page.generation;
    const linux = await page.evaluate(async () =>
      (await (await import('./boot-modules.mjs')).bootModules).manifest.linux_userland);
    assert.equal(linux,false,'Expected the lite package');
    result.current = 'udp-start';
    await startService(page);
    result.current = 'prepare';
    await prepare(page);
    await armCity(page);
    await exchange(page,context);
    result.current = 'udp-stop';
    await stopService(page);
    const end = JSON.parse(await page.locator('#boot-record').textContent());
    assert(end.operable && !end.page.halted);
    assert.equal(end.page.kernel_boot,boot.page.kernel_boot);
    assert.equal(end.page.workers_live,boot.page.workers_live);
    assert.equal(context.pages().length,1);
    assert.deepEqual(errors,[]);
    assert.equal(blocked,0);
    await context.close();
    result.current = 'finished';
    result.completed = true;
  } finally { await browser.close(); }
}
export {observeWorkers, startService, prepare, armCity, draft, panel, comparePixels,
  health, noSavedNote, savedNote, localContext, stopService, result};

if (import.meta.url===pathToFileURL(process.argv[1]).href) {
  try { await main(); }
  catch (error) {
    result.error = String(error.message).slice(0,800);
    process.exitCode = 1;
  }
  console.log(JSON.stringify(result));
}
