// Exercise the packaged, unmodified page via the keyboard, including real
// guest process completion and a persistent shell in the same browser tab.
import { chromium, webkit, firefox } from 'playwright';
import assert from 'node:assert/strict';
import { performance } from 'node:perf_hooks';
import { NO_USERLAND } from '../site/console.mjs';

const [url, name = 'chromium', screenshot] = process.argv.slice(2);
const browser = await ({ chromium, webkit, firefox })[name].launch(
  name === 'chromium' ? { channel: 'chromium' } : {});
const page = await browser.newPage({viewport: {width:1152, height:900}, reducedMotion:'reduce'});
const errors = [], fetched = [], archive = [];
page.on('pageerror',error=>errors.push(error.message));
page.on('request',request=>{
  const path=new URL(request.url()).pathname;
  fetched.push(path);
  if (path.endsWith('/rootfs.cpio')) archive.push(request.headers().range ?? 'whole');
});
const report = { role:'diagnostic_fallback', acceptance_eligible:false, release_proof:false,
  browser:name, version:browser.version(), steps:[] };
const input = page.locator('#desktop-line');
const log = page.locator('#desktop-transcript');
const record = async () => JSON.parse(await page.locator('#boot-record').textContent());
async function line(command, pattern) {
  const start = performance.now();
  const before = await log.textContent();
  await input.fill(command);
  await input.press('Enter');
  await page.waitForFunction(() => {
    const line = document.querySelector('#desktop-line');
    return !line.readOnly && !line.value && line.getAttribute('aria-busy') !== 'true';
  }, null, {timeout:120000});
  const after = await log.textContent();
  const output = after.slice(before.length);
  assert(output.includes('kagi-sh> ' + command), output);
  const answer = output.split('\n').slice(1).join('\n');
  if (pattern) assert.match(answer,pattern);
  report.steps.push({command, ms:Math.round(performance.now()-start)});
  return answer;
}

try {
  const start = performance.now();
  await page.goto(url);
  await page.locator('#desktop-line:enabled').waitFor();
  report.boot_ms = Math.round(performance.now()-start);
  const first = await record();
  assert(first.operable);
  report.boot = first.page.kernel_boot;
  report.generation = first.page.generation;
  await line('apps', /hello_world/);
  await line('spawn', /Hello from Kagiroi User Space!\n終了コード 0/);
  const observed = await record();
  assert.equal(observed.steps.at(-2).app,'hello_world');
  assert.equal(observed.steps.at(-1).outcome,0);
  await line('run hello_world', /Hello from Kagiroi User Space!/);
  assert.equal(fetched.filter(path=>/\/hello_world\.wasm(?:\.pack)?$/.test(path)).length,1);
  await line('spawn win', /Hello from Kagiroi Windows Compat!/);
  await line('spawn ipc', /IPC 応答 · pong/);
  await input.fill('書きかけ 🌅');
  await input.press('ArrowUp');
  await page.waitForFunction(()=>document.querySelector('#desktop-line').value==='spawn ipc');
  await input.press('ArrowDown');
  await page.waitForFunction(()=>document.querySelector('#desktop-line').value==='書きかけ 🌅');
  // Hold the first download until *after* cancellation was delivered.
  const slow = /\/busy_loop\.wasm(?:\.pack)?$/;
  let held;
  const intercepted = new Promise(resolve=>{ held=resolve; });
  await page.route(slow,route=>held(route));
  await input.fill('run busy_loop');
  await Promise.all([page.waitForRequest(slow),input.press('Enter')]);
  const route = await intercepted;
  try {
    await input.press('Control+c');
    await page.waitForFunction(()=>document.querySelector('#desktop-transcript').textContent.includes('停止しました'));
  } finally {
    await route.continue();
    await page.unroute(slow);
  }
  await input.fill('run spin_nosyscall');
  await input.press('Enter');
  await page.locator('#desktop-line[aria-busy="true"]').waitFor();
  await page.waitForFunction(()=>document.querySelector('#native-status').textContent.includes('直接 Wasm'));
  await input.press('Control+c');
  await page.waitForFunction(()=>document.querySelector('#desktop-transcript').textContent.split('停止しました').length===3);
  await line('spawn hello', /Hello from Kagiroi User Space!/);
  assert.equal((await record()).units_live,first.units_live);
  assert(!fetched.some(path=>path.endsWith('/rootfs.cpio')));
  if (await page.locator('#linux-tab').evaluate(el=>!el.hidden)) {
    await line('linux export WORK=dawn; cd /etc; echo "$PWD"', /\/etc/);
    await line('linux printf "%s %s\\n" "$WORK" "$PWD"', /dawn \/etc/);
    await line("linux printf '3\\n7\\n' | /usr/bin/gawk '{s+=$1} END {print s}'", /^10/m);
    await line("linux /usr/bin/python3 -c 'print(sum(range(101)))'", /^5050/m);
    // Ctrl+C ends what the shell runs, not the shell.
    await input.fill('linux ls /etc/os-release; sleep 60');
    await input.press('Enter');
    await page.waitForFunction(()=>document.querySelector('#output').textContent.endsWith('\n/etc/os-release\n'));
    await input.press('Control+c');
    await page.waitForFunction(()=>document.querySelector('#linux-status').textContent==='入力待ち');
    await line('linux echo "$? $WORK"', /130 dawn/);
    // The basic commands need no `linux` in front. A program that waits for
    // input keeps the line until Ctrl+C.
    await line('cat os-release | grep -c Debian; pwd', /^[1-9]\d*\n\/etc$/m);
    await line('df', /df: .*ディスクがない/);
    await input.fill('ca');
    await input.press('Tab');
    await page.waitForFunction(()=>document.querySelector('#desktop-line').value==='cat ');
    await input.press('Enter');
    await page.waitForFunction(()=>document.querySelector('#output').textContent.trimEnd().endsWith('$ cat') &&
      document.querySelector('#linux-status').textContent==='入力待ち');
    assert.equal(await input.getAttribute('aria-busy'),'true');
    await input.press('Control+c');
    await page.locator('#desktop-line:not([aria-busy=true])').waitFor({state:'attached',timeout:10000});
    await line('ls -d /etc', /^\/etc$/m);
    // A range server delivers parts of the image on demand, each of them once.
    assert(archive.length && new Set(archive).size===archive.length,archive.join());
    report.archiveRequests = archive.length;
    report.linux = true;
  } else {
    // The transcript omits soft wraps. At 1152 × 900 the terminal has
    // 92 cells per row. This notice uses only ASCII and full-width Japanese.
    const cells = [...NO_USERLAND].reduce((n, ch) => n + (ch.codePointAt(0) < 128 ? 1 : 2), 0);
    assert(cells <= 92, `Linux notice wraps at the default width (${cells} cells)`);
    for (const command of ['linux echo hello', 'ls -l /', 'ls']) {
      assert.equal(await line(command), NO_USERLAND + '\n');
    }
    report.notice = { text: NO_USERLAND, cells };
    report.linux = false;
  }
  assert.equal((await record()).page.kernel_boot,report.boot);
  if (screenshot) await page.screenshot({path:screenshot});
  await line('note');
  await page.locator('#note:enabled').waitFor();
  const note='朝のメモ 🌅';
  await page.locator('#note').fill(note);
  await page.locator('#save').click();
  await page.waitForFunction(()=>document.querySelector('#status').textContent.includes('保存しました'));
  await page.reload();
  await page.waitForFunction(expected=>document.querySelector('#note').value===expected,note);
  report.saved = true;
  assert.deepEqual(errors,[]);
  console.log(JSON.stringify(report));
} catch (error) {
  console.error({report,errors,transcript:await log.textContent(),status:await page.locator('#desktop-status').textContent()});
  if (screenshot) await page.screenshot({path:screenshot});
  throw error;
} finally {
  await browser.close();
}
