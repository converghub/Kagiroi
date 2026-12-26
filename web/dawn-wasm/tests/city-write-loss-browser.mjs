// No kernel handoff and no accelerated timers. Hold the real DisplayOS
// receipts AFTER storage committed, first briefly and then past cancellation.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { localContext, observeWorkers, prepare, savedNote, startService, result } from './city-continuity.mjs';

function delayReplies() {
  const log = window.deferred = {writes:0,received:0,released:0,submitted:0,restores:0};
  window.Worker = class extends Worker {
    constructor(url,options) {
      super(url,options);
      const path = new URL(url,document.baseURI).pathname;
      if (path.endsWith('/native-worker.mjs')) {
        this.addEventListener('message',event => {
          if (!log.dropDatagram || event.data.type !== 'datagram-reply') return;
          event.stopImmediatePropagation();
          window.lateDatagram = () => this.onmessage({data:event.data});
        });
      }
      if (!path.endsWith('/display.mjs')) return;
      let ticket;
      const post = this.postMessage.bind(this);
      this.postMessage = (request,...args) => {
        if (request.op === 'restore') log.restores++;
        if (request.op === 'save') {
          log.writes++;
          log.submitted = performance.now();
          ticket = request.id;
        }
        return post(request,...args);
      };
      this.addEventListener('message',event => {
        if (!ticket || event.data.id !== ticket) return;
        ticket = null;
        event.stopImmediatePropagation();
        log.received++;
        window.releaseHeld = () => {
          delete window.releaseHeld;
          log.released++;
          this.dispatchEvent(new MessageEvent('message',{data:event.data}));
        };
      });
    }
  };
}

const entry = new URL(process.argv[2]);
assert.equal(entry.search,'');
Object.assign(result,{schema:'kagiroi.web.write_loss.v1', scope:'ordinary Web Dawn boot',
  direct_merge:false, outside:0, errors:[], downloads:0});
const browser = await chromium.launch({channel:'chromium'});
result.chromium = browser.version();
const deadline = setTimeout(() => browser.close().catch(() => {}),60000);
try {
  const context = await localContext(browser,entry);
  await context.addInitScript({content:'(' + observeWorkers + ')();(' + delayReplies + ')();'});
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  page.on('pageerror',error => result.errors.push(error.message));
  page.on('download',() => result.downloads++);
  result.current = 'ordinary boot';
  await page.goto(entry.href);
  await page.locator('#desktop-line:enabled').waitFor({state:'attached'});
  const boot = await page.locator('#boot-record').evaluate(node => JSON.parse(node.textContent));
  assert(boot.operable && boot.page.mode === 'normal');
  result.boot = boot.page.kernel_boot;
  result.bundle = boot.page.generation;
  assert.equal(await page.locator('#runtime-monitor').count(),0);
  assert(await page.evaluate(async () => {
    const runtime = await (await import('./boot-modules.mjs')).bootModules;
    return !runtime.handoff && !runtime.continuity && !runtime.services;
  }));

  const first = '最初の下書き', second = first+'と新しい入力', third = second+'と続き';
  const note = page.locator('#note'), save = page.locator('#save');
  const status = text => page.locator('#status').filter({hasText:text});
  const saveAndContinue = async (revision,next) => {
    await save.click();
    await page.waitForFunction(n => deferred.received === n,revision);
    assert(await save.isDisabled());
    assert(await note.isEditable());
    await note.fill(next);
    await page.waitForFunction(n => document.querySelector('#metrics').textContent === '文字数 '+n,next.length);
    await status('前の保存結果は未確認').waitFor();
    await page.evaluate(() => document.querySelector('#save').onclick());
  };

  await startService(page);
  result.current = 'reject impossible restore';
  await prepare(page,{parts:[first]});
  // Ask for a version that does not exist. Only a known pre-commit
  // refusal may leave subsequent writes enabled without a commit receipt.
  await page.evaluate(() => document.querySelector('#restore').onclick());
  await status('以前の保存版がありません').waitFor();
  assert.equal(await savedNote(page),undefined);
  assert.equal(await note.inputValue(),first);
  assert(await save.isEnabled());
  result.steps.push('pre-commit rejection permits first save');
  result.current = 'edit before first receipt';
  await saveAndContinue(1,second);
  await page.evaluate(() => releaseHeld());
  await status('第 1 版を保存しました。新しい入力は未保存です。').waitFor();
  assert.equal(await note.inputValue(),second);
  assert(await save.isEnabled());
  const before = await savedNote(page);
  assert.equal(before.revision,1);
  assert.equal(before.current.note,first);
  result.steps.push('first receipt retains newer unsaved input');

  result.current = 'lose second receipt';
  await saveAndContinue(2,third);
  await page.evaluate(() => {
    deferred.dropDatagram = true;
    const form = document.querySelector('#native-datagram');
    form.requestSubmit();
    form.requestSubmit();
  });
  await status('再送せず').waitFor({timeout:22000});
  result.lossObservedMs = await page.evaluate(() => performance.now() - deferred.submitted);
  assert(result.lossObservedMs >= 15000);
  const after = await savedNote(page);
  assert.equal(after.revision,2);
  assert.equal(after.current.note,second);
  assert.deepEqual(after.previous,before.current);
  assert.equal(await note.inputValue(),third);
  result.steps.push('real deadline and committed revision 2');

  result.current = 'late receipt and duplicates';
  await page.evaluate(async () => {
    releaseHeld();
    await document.querySelector('#save').onclick();
    await document.querySelector('#restore').onclick();
  });
  await note.fill(third+'。');
  await status('保存結果は未確認').waitFor();
  assert(await save.isDisabled());
  assert(await page.locator('#restore').isDisabled());
  const download = page.waitForEvent('download');
  await page.locator('#export').click();
  await download;
  await page.evaluate(() => document.querySelector('#export').onclick());
  assert(await page.locator('#export').isDisabled());
  await page.locator('#check-download').click();
  assert(await page.locator('#export').isEnabled());
  assert(await save.isDisabled());
  await status('保存結果は未確認').waitFor();
  assert.equal(await note.inputValue(),third+'。');
  assert.deepEqual(await savedNote(page),after);
  result.revision = after.revision;
  result.events = await page.evaluate(() => {
    const {writes,received,released,restores} = deferred;
    return {writes,received,released,restores};
  });
  assert.deepEqual(result.events,{writes:2,received:2,released:2,restores:1});
  assert.equal(result.downloads,1);
  assert.equal(result.outside,0);
  assert.deepEqual(result.errors,[]);
  result.steps.push('late reply ignored, no redispatch, export independent');
  result.current = 'late datagram from retired service';
  await page.keyboard.press('F2');
  await page.locator('#native-tab').click();
  await page.locator('#native-datagram').waitFor({state:'hidden'});
  await page.evaluate(async () => {
    await lateDatagram();
    document.querySelector('#native-datagram').requestSubmit();
  });
  await page.locator('#datagram-response').filter({hasText:'通信結果は未確認'}).waitFor();
  const service = await page.evaluate(() => {
    const [s] = cityContinuity.services;
    return {pid:s.pid, starts:s.starts, sent:s.sent.length, replies:s.replies.length,
      failures:s.failures, stops:s.stops};
  });
  assert.deepEqual(service,{pid:result.udp.pid, starts:1, sent:2, replies:2, failures:[], stops:1});
  Object.assign(result.udp,service,{withheld:1});
  result.steps.push('one confirmed and one withheld datagram, no retries');
  assert.equal(result.outside,0);
  assert.deepEqual(result.errors,[]);
  await context.close();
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
