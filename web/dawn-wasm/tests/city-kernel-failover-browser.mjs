// Exercise the actual private runtime on one boot. Test injection is confined
// to this context; no fault switch, injected code or token enters the package.
import assert from 'node:assert/strict';
import { rename } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { observeWorkers, startService, prepare, health, noSavedNote, savedNote, localContext, stopService, result }
  from './city-continuity.mjs';
import { injectFailures } from './city-faults.mjs';

const entry = new URL(process.argv[2]);
const videoDir = process.argv[3];
const viewport = {width:1152,height:900};
entry.searchParams.set('handoff','optimized');
Object.assign(result,{schema:'kagiroi.web.failover_trial.v1', scope:'one private Web Dawn boot',
  direct_merge:false, recording:Boolean(videoDir), viewport,
  outside:0, errors:[], downloads:0, recoveries:[], replacements:[]});
const browser = await chromium.launch({channel:'chromium'});
result.chromium = browser.version();
const deadline = setTimeout(() => browser.close().catch(() => {}),120000);
try {
  const context = await localContext(browser,entry,{viewport,
    recordVideo:videoDir ? {dir:videoDir,size:viewport} : undefined});
  await context.addInitScript({content:'(' + observeWorkers + ')();(' + injectFailures + ')();'});
  const page = await context.newPage();
  const pace = async ms => { if (videoDir) await page.waitForTimeout(ms); };
  page.setDefaultTimeout(15000);
  page.on('pageerror',error => result.errors.push(error.message));
  page.on('download',() => result.downloads++);
  result.current = 'boot';
  await page.goto(entry.href);
  await page.locator('#desktop-line:enabled').waitFor({state:'attached'});
  const boot = () => page.locator('#boot-record').evaluate(node => JSON.parse(node.textContent));
  const first = await boot();
  assert(first.operable && first.page.mode === 'normal');
  result.boot = first.page.kernel_boot;
  result.bundle = first.page.generation;
  await pace(1000);
  await startService(page);
  await pace(1100);
  const lead = '開発日誌\n街の仲間と';
  const parts = ['開発日誌\n','街の仲間と','通信中です。\n','共同作業の','記録を'];
  const draft = parts.join('');
  await prepare(page,{parts,pause:videoDir ? 290 : 0});
  await page.evaluate(async () => { window.runtime = await (await import('./boot-modules.mjs')).bootModules; });
  const panel = page.locator('#runtime-monitor');
  await panel.waitFor();
  await pace(1500);
  const settled = () => page.waitForFunction(() => {
    const work = runtime.workStatus();
    return work.queued === 0 && work.sent === work.acknowledged && work.failed === 0;
  });
  const change = async generation => {
    await settled();
    await page.evaluate(() => {
      window.nextHandoff = new Promise(resolve => runtime.observe(e => resolve(e.detail),{once:true}));
    });
    await page.locator('#runtime-switch').click();
    const receipt = await page.evaluate(() => nextHandoff);
    await page.locator('#runtime-monitor[data-mode=paired]').waitFor();
    await pace(1400);
    assert.equal(receipt.action,'replace');
    assert.equal(receipt.generation,generation+1);
    assert.equal(receipt.sameBinary,false);
    assert(receipt.continuity.mirrored && !receipt.continuity.blocked);
    assert.equal(receipt.continuity.boot,result.boot);
    assert.equal(receipt.continuity.recovered,generation/2);
    result.replacements.push(receipt);
  };
  const recovered = async (generation,reason,operation) => {
    await settled();
    await page.locator('#runtime-monitor[data-mode=recovered]').waitFor();
    await page.waitForFunction(n => recoveryFrames.length === n,generation/2);
    await pace(2200);
    const proof = await page.evaluate(async g => ({
      snapshot:runtime.continuity(), work:runtime.workStatus(), panes:originalPanes(),
      stale:await runtime.handoff('restore',g-1).then(() => false, () => true)
    }),generation);
    const {snapshot:s} = proof;
    assert(proof.panes && proof.stale && !s.blocked && !s.mirrored);
    assert.equal(s.generation,generation);
    assert.equal(s.boot,result.boot);
    assert.equal(s.sequence,s.matched + s.recovered);
    assert.equal(s.recovered,generation/2);
    const event = s.lastRecovery;
    assert.equal(event.generation,generation);
    assert.equal(event.sequence,s.sequence);
    assert.equal(event.reason,reason);
    assert.equal(event.operation,operation);
    assert(event.pauseMs >= 0 && event.compareMs >= 0);
    result.recoveries.push(proof);
  };

  result.current = 'kernel verdict during conversion';
  const note = page.locator('#note'), reading = page.locator('#kana-reading');
  const range = [lead.length,lead.length+'通信'.length];
  await note.evaluate((n,range) => n.setSelectionRange(...range),range);
  await page.locator('#kana-toggle').click();
  await reading.fill('こうしん');
  await pace(1200);
  await change(0);
  await reading.press('Space');
  await settled();
  await pace(1000);
  await page.evaluate(() => {
    const list = [...document.querySelector('#kana-list').children];
    window.sameChoices = () => list.length > 1 &&
      list.every((node,i) => node === document.querySelector('#kana-list').children[i]);
    faults.arm = 'udp';
    const form = document.querySelector('#native-datagram');
    form.requestSubmit();
    form.requestSubmit(); // same form, first request still in flight
  });
  await health(page,2,true);
  await recovered(2,'result_mismatch','domain_authorized');
  assert(await page.evaluate(() => sameChoices() && document.activeElement.id === 'kana-reading'));
  assert.equal(await reading.inputValue(),'こうしん');
  assert.equal(await page.locator('#kana-list [aria-selected=true]').textContent(),'交信');
  assert.equal(await note.inputValue(),draft);
  assert.deepEqual(await note.evaluate(n => [n.selectionStart,n.selectionEnd]),range);
  await reading.press('Enter');
  const text = lead+'交信'+draft.slice(range[1]);
  assert.equal(await note.inputValue(),text);
  await pace(1200);
  const modifier = process.platform === 'darwin' ? 'Meta+' : 'Control+';
  await page.keyboard.press(modifier+'z');
  assert.equal(await note.inputValue(),draft);
  await pace(850);
  await page.keyboard.press(modifier+'Shift+z');
  assert.equal(await note.inputValue(),text);
  await pace(1100);
  result.steps.push('kana candidate, selection, edit, Undo, Redo');

  result.current = 'supervisor trap during unsaved composition';
  await change(2);
  const cdp = await context.newCDPSession(page);
  const trigger = () => page.evaluate(() => { faults.arm = 'edit'; });
  await note.evaluate(n => n.setSelectionRange(n.value.length,n.value.length));
  await trigger();
  await cdp.send('Input.imeSetComposition',{text:'へんしゅう',selectionStart:0,selectionEnd:5});
  await recovered(4,'execution_failed','consume_reply');
  assert.equal(await note.inputValue(),text+'へんしゅう');
  assert.deepEqual(await note.evaluate(n => [n.selectionStart,n.selectionEnd]),[text.length,text.length+5]);
  await cdp.send('Input.imeSetComposition',{text:'編集',selectionStart:0,selectionEnd:2});
  await pace(1000);
  await cdp.send('Input.insertText',{text:'編集'});
  await cdp.detach();
  await settled();
  const final = text+'編集';
  assert.equal(await note.inputValue(),final);
  await noSavedNote(page);
  await health(page,3);
  await pace(1300);
  result.steps.push('composition, continued conversion, no save');

  result.current = 'supervisor trap after commit';
  await change(4);
  await page.evaluate(() => { faults.arm = 'save'; });
  await page.locator('#save').click();
  await page.locator('#status').filter({hasText:'第 1 版を保存しました。'}).waitFor();
  await recovered(6,'execution_failed','consume_reply');
  const row = await savedNote(page);
  assert.equal(row.revision,1);
  assert.equal(row.current.note,final);
  assert.equal(row.previous.note,'');
  await page.evaluate(() => repeatWrite());
  await page.waitForFunction(() => faults.refused === 1);
  assert.deepEqual(await savedNote(page),row);
  await pace(1050);
  result.steps.push('one durable write, duplicate request refused');

  result.current = 'unconfirmed storage and download';
  await change(6);
  await note.fill(final+'・追記');
  await pace(950);
  await page.evaluate(() => { faults.arm = 'wrong_revision'; });
  await page.locator('#save').click();
  await page.waitForFunction(() => runtime.workStatus().writeStatus === 'receipt_unverified');
  await page.locator('#status').filter({hasText:'保存結果は未確認'}).waitFor();
  await pace(2100);
  assert(await page.locator('#save').isDisabled());
  assert(await page.locator('#restore').isDisabled());
  const newer = await savedNote(page);
  assert.equal(newer.revision,2);
  assert.deepEqual(newer.previous,row.current);
  assert.equal(newer.current.note,final+'・追記');
  const download = page.waitForEvent('download');
  await page.locator('#export').click();
  await download;
  assert(await page.locator('#export').isDisabled());
  assert(await page.locator('#check-download').isVisible());
  await pace(1800);
  await page.evaluate(async () => {
    await document.querySelector('#save').onclick();
    await document.querySelector('#export').onclick();
  });
  await page.locator('#runtime-switch').click();
  await page.waitForFunction(() => runtime.continuity().generation === 8);
  await settled();
  assert(await page.locator('#save').isDisabled());
  assert(await page.locator('#export').isDisabled());
  assert.equal(await note.inputValue(),newer.current.note);
  assert.deepEqual(await savedNote(page),newer);
  await health(page,4);
  await pace(2300);
  result.work = await page.evaluate(() => runtime.workStatus());
  result.frames = await page.evaluate(() => recoveryFrames);
  assert.deepEqual(result.frames.map(f => f.operation),['udp','edit','save']);
  assert(result.frames.every(f => f.frameGapMs >= f.faultToFrameMs && f.faultToFrameMs >= 0));
  result.failures = await page.evaluate(() => faults);
  result.writes = await page.evaluate(() => cityContinuity.writes);
  assert(result.work.writeUnconfirmed && result.work.downloadUnconfirmed);
  assert.equal(result.writes,2);
  assert.deepEqual(result.failures,{arm:null,trips:['udp','edit','save','wrong_revision'],
    stale:1,refused:1,responses:2});
  assert.equal(result.downloads,1);
  result.steps.push('unconfirmed operations, no redispatch');
  await stopService(page);
  const end = await boot();
  assert.equal(end.page.kernel_boot,result.boot);
  assert.equal(end.page.workers_live,first.page.workers_live);
  assert(end.operable && !end.page.halted);
  assert.equal(result.outside,0);
  assert.deepEqual(result.errors,[]);
  const video = page.video();
  await context.close();
  if (videoDir) await rename(await video.path(),join(videoDir,'continuity.webm'));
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
