// Local development diagnostic. No new boot, raw memory export or network backend.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { observeWorkers, startService, prepare, draft, health, noSavedNote, stopService, result }
  from './city-continuity.mjs';

const entry = new URL(process.argv[2]);
assert.equal(entry.origin, 'http://127.0.0.1:' + entry.port);
assert.match(entry.pathname, /^\/[0-9a-f]{64}\/$/);
const optimized = process.argv[3] === 'optimized';
entry.searchParams.set('handoff',optimized ? 'optimized' : 'local');
Object.assign(result, { scope:'Dawn Web, replacement and return', optimized,
  schema:'kagiroi.web.kernel_pair.v1', outside:0, errors:[], exchanges:[] });
const browser = await chromium.launch({ channel:'chromium' });
const deadline = setTimeout(() => browser.close().catch(() => {}), 120000);
try {
  const context = await browser.newContext({ viewport:{width:1280,height:920}, locale:'ja-JP',
    reducedMotion:'reduce', serviceWorkers:'block', acceptDownloads:false });
  await context.route('**/*', route => {
    const request = route.request();
    if (new URL(request.url()).origin === entry.origin && ['GET','HEAD'].includes(request.method()))
      return route.continue();
    result.outside++;
    return route.abort();
  });
  await context.routeWebSocket('**/*', socket => { result.outside++; return socket.close(); });
  await context.addInitScript(observeWorkers);
  const page = await context.newPage();
  page.setDefaultTimeout(20000);
  page.on('pageerror', e => result.errors.push(e.message));
  await page.goto(entry.href);
  await page.locator('#desktop-line:enabled').waitFor({state:'attached'});
  const boot = () => page.locator('#boot-record').evaluate(node => JSON.parse(node.textContent));
  const before = await boot();
  assert(before.operable && before.page.mode === 'normal');
  result.boot = before.page.kernel_boot;
  result.bundle = before.page.generation;
  await startService(page);
  await prepare(page);
  const note = page.locator('#note'), reading = page.locator('#kana-reading');
  await note.evaluate(n => n.setSelectionRange(4,4));
  await page.locator('#kana-toggle').click();
  await reading.fill('こうしん');
  await reading.press('Space');
  await page.evaluate(async pid => {
    const { kernel, supervisor, handoff } = await (await import('./boot-modules.mjs')).bootModules;
    const choices = [...document.querySelector('#kana-list').children];
    const windowRect = () => {
      const {x, y, width, height} = document.querySelector('#tool-window').getBoundingClientRect();
      return [x,y,width,height];
    };
    const rect = windowRect();
    const caller = kernel.adopt(pid);
    const original = kernel.supervisorImports.units_live;
    const originalMemory = supervisor.memory;
    const launcher = supervisor.launcher_unit;
    const initialLauncher = launcher();
    const count = kernel.domainCount();
    let ticket = supervisor.register_reply(pid);
    if (!ticket || !caller.permits(1)) throw Error('実行中のアプリを確認できません。');
    window.exchange = async (action, generation) => {
      const old = kernel.supervisorImports.units_live;
      const memory = supervisor.memory;
      const start = performance.now();
      const pending = handoff(action, generation);
      const refused = await handoff(action, generation).then(() => false, () => true);
      const receipt = await pending;
      const end = performance.now();
      const stale = await handoff(action === 'replace' ? 'restore' : 'replace', generation)
        .then(() => false, () => true);
      if (!stale || !refused || kernel.supervisorImports.units_live === old || supervisor.memory === memory ||
          (kernel.supervisorImports.units_live === original) !== (action === 'restore') ||
          (supervisor.memory === originalMemory) !== (action === 'restore') ||
          !caller.permits(1) || launcher() !== initialLauncher || count !== kernel.domainCount() ||
          !supervisor.boot_operable() || supervisor.boot_failed()) throw Error('実行先またはアプリが一致しません。');
      if (supervisor.consume_reply(initialLauncher,ticket,false) ||
          !supervisor.consume_reply(pid,ticket,false) || supervisor.consume_reply(pid,ticket,false))
        throw Error('応答の消失または重複を検出しました。');
      if (action === 'replace') {
        const next = supervisor.register_reply(pid);
        if (next <= ticket) throw Error('新しい応答を登録できません。');
        ticket = next;
      }
      if (!originalPanes() || cityContinuity.writes || choices.length !== document.querySelector('#kana-list').children.length ||
          !choices.every((node,i) => node === document.querySelector('#kana-list').children[i]) ||
          windowRect().some((v,i) => v !== rect[i])) throw Error('編集中の状態が変化しました。');
      return {...receipt, start, end, workMs:end-start, replyConsumedOnce:true, stale, refused, window:rect};
    };
  }, result.udp.pid);
  result.services = [];
  const services = async (action, generation) => {
    if (!optimized) return;
    const order = action === 'replace' ? ['storage','display'] : ['display','storage'];
    for (const name of order) {
      const receipt = await page.evaluate(async ([name,action,generation]) => {
        const {handoffService} = await (await import('./boot-modules.mjs')).bootModules;
        const item = await handoffService(name,action,generation);
        const rejected = await handoffService(name,action,generation).then(() => false, () => true);
        return {...item,rejected};
      }, [name,action,generation]);
      assert.equal(receipt.name,name);
      assert.equal(receipt.action,action);
      assert.equal(receipt.generation,generation+1);
      assert(receipt.rejected && receipt.pid > 0 && receipt.bytes > 0 && receipt.pauseMs >= 0);
      if (generation) assert.equal(receipt.pid,result.services.find(s => s.name === name).pid);
      result.services.push(receipt);
    }
  };
  for (const [generation, action] of ['replace','restore'].entries()) {
    if (!generation) await services(action,generation);
    result.current = action;
    const n = generation+2;
    const phase = await page.evaluate(async ([action,generation]) => {
      const s = cityContinuity.services[0];
      const before = s.sent.length;
      const frame = () => new Promise(resolve => requestAnimationFrame(() => resolve(performance.now())));
      const tick = await frame();
      document.querySelector('#native-datagram').requestSubmit();
      const receipt = await window.exchange(action,generation);
      const frameGapMs = (await frame()) - tick;
      return {...receipt, frameGapMs, before};
    }, [action,generation]);
    const service = await health(page,n,true);
    assert.equal(phase.before,n-1);
    assert.equal(phase.sameBinary,!optimized);
    if (optimized) {
      for (const name of ['kernel','orchestrator','display','storage']) {
        const {from,to} = phase.variants[name];
        assert.match(from,/^sha256-[A-Za-z0-9+/]{43}=$/);
        assert.match(to,/^sha256-[A-Za-z0-9+/]{43}=$/);
        assert.notEqual(from,to);
      }
    }
    assert.equal(phase.generation,n-1);
    assert(phase.kernelBytes > 0 && phase.supervisorBytes > 0);
    phase.datagram = {sent:service.sent[n-1].at, replied:service.replies[n-1].at};
    phase.datagramSpansExchange = phase.datagram.sent <= phase.start && phase.datagram.replied >= phase.end;
    result.exchanges.push(phase);
    assert(phase.datagramSpansExchange, 'Missing in-flight datagram');
    assert(phase.window[2]>0 && phase.window[3]>0);
    assert.equal(await reading.inputValue(), 'こうしん');
    assert.equal(await note.inputValue(), draft);
    assert.equal(await page.locator('#kana-list [aria-selected=true]').textContent(), '交信');
    assert.deepEqual(await note.evaluate(n => [n.selectionStart,n.selectionEnd]), [4,4]);
    assert.equal((await boot()).page.kernel_boot, result.boot);
    if (generation) await services(action,generation);
    result.steps.push(action);
  }
  await reading.press('Enter');
  const text = draft.slice(0,4)+'交信'+draft.slice(4);
  assert.equal(await note.inputValue(),text);
  const key = process.platform === 'darwin' ? 'Meta' : 'Control';
  await page.keyboard.press(key+'+z');
  assert.equal(await note.inputValue(),draft);
  await page.keyboard.press(key+'+z');
  assert.equal(await note.inputValue(),draft.replace('!',''));
  await page.keyboard.press(key+'+Shift+z');
  assert.equal(await note.inputValue(),draft);
  await page.keyboard.press(key+'+Shift+z');
  assert.equal(await note.inputValue(),text);
  result.steps.push('commit','undo twice','redo twice');
  await health(page,4);
  await noSavedNote(page);
  result.current = 'persistent note';
  const change = (action, generation) => page.evaluate(async ([action,generation]) =>
    (await (await import('./boot-modules.mjs')).bootModules).handoff(action,generation),[action,generation]);
  const saved = () => page.evaluate(async () => {
    const read = req => new Promise((resolve,reject) => {
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    const db = await read(indexedDB.open('kagiroi-dawn-notes-v1'));
    try { return await read(db.transaction('workspace').objectStore('workspace').get('active')); }
    finally { db.close(); }
  });
  await services('replace',2);
  const active = await change('replace',2);
  await page.locator('#save').click();
  await page.locator('#status').filter({hasText:'第 1 版を保存しました。'}).waitFor();
  const row = await saved();
  assert.equal(row.revision,1);
  assert.equal(row.current.note,text);
  await note.fill(text+'・編集中');
  const returned = await change('restore',3);
  await services('restore',3);
  assert.deepEqual(await saved(),row);
  assert.equal(await note.inputValue(),text+'・編集中');
  assert.equal(await page.evaluate(() => cityContinuity.writes),1);
  // A successful write through the restored service proves its session
  // sequence also advanced, beyond the database row observed above.
  await page.locator('#save').click();
  await page.locator('#status').filter({hasText:'第 2 版を保存しました。'}).waitFor();
  const resumed = await saved();
  assert.equal(resumed.revision,2);
  assert.equal(resumed.current.note,text+'・編集中');
  assert.deepEqual(resumed.previous,row.current);
  assert.equal(await page.evaluate(() => cityContinuity.writes),2);
  result.persisted = { active, returned, revision:row.revision, resumedRevision:resumed.revision,
    writes:2, unsavedPreserved:true, previousPreserved:true };
  await stopService(page);
  const end = await boot();
  assert.equal(end.page.kernel_boot,result.boot);
  assert.equal(end.page.workers_live,before.page.workers_live);
  assert(end.operable && !end.page.halted);
  assert.equal(result.outside,0);
  assert.deepEqual(result.errors,[]);
  result.maxPauseMs = Math.max(active.pauseMs, returned.pauseMs, ...result.exchanges.map(r => r.pauseMs));
  result.maxServicePauseMs = optimized ? Math.max(...result.services.map(s => s.pauseMs)) : null;
  result.maxFrameGapMs = Math.max(...result.exchanges.map(r => r.frameGapMs));
  result.current = 'finished';
  result.completed = true;
} catch (error) {
  result.error = error.stack;
  process.exitCode = 1;
} finally {
  clearTimeout(deadline);
  await browser.close();
  console.log(JSON.stringify(result,null,2));
}
