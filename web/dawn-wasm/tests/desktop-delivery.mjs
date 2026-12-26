// Test a static deployment at its real URL, including a nested path.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
const url = process.argv[2];
if (!url) throw Error('Pass the URL of a packaged Dawn desktop');
const browser = await chromium.launch({ channel: 'chromium' });
try {
  const ctx = await browser.newContext({ reducedMotion: 'reduce' });
  const page = await ctx.newPage();
  const paths = [];
  ctx.on('request', (req) => paths.push(new URL(req.url()).pathname));
  async function open() {
    const start = performance.now();
    await page.goto(url);
    await page.waitForSelector('#desktop-viewport[data-phase="desktop"]');
    const timing = await page.evaluate(() => {
      const rows = performance.getEntriesByType('resource');
      return {
        bodyBytes: rows.reduce((s, r) => s + r.encodedBodySize, 0),
        networkBytes: rows.reduce((s, r) => s + r.transferSize, 0),
        requests: rows.length,
        displayNetworkBytes: rows.find((r) => r.name.endsWith('/display.wasm.pack'))?.transferSize
      };
    });
    return { ...timing, readyMs: Math.round(performance.now() - start) };
  }
  const cold = await open();
  assert(paths.some((p) => p.endsWith('/display.wasm.pack')));
  assert(
    !paths.some((p) =>
      /\/(NotoSansJP-Regular\.otf|rootfs\.cpio|cpu\.wasm|process\.mjs|display\.wasm)$/.test(p)
    )
  );
  await page.goto('about:blank');
  const warm = await open();
  assert.equal(warm.displayNetworkBytes, 0);
  // A genuine saved, native shell.conf can ask for Japanese UI text.
  await page.evaluate(async () => {
    const db = await new Promise((resolve, reject) => {
      const req = indexedDB.open('kagiroi-dawn-notes-v1', 1);
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    await new Promise((resolve, reject) => {
      const tx = db.transaction('workspace', 'readwrite');
      tx.objectStore('workspace').put(
        { version: 1, config: 'custom.status = 日本語 | 時間: uptime\npanels = status, frame\n' },
        'shell.conf'
      );
      tx.oncomplete = resolve;
      tx.onerror = () => reject(tx.error);
    });
    db.close();
  });
  let release;
  const hold = new Promise((resolve) => {
    release = resolve;
  });
  await page.route('**/fonts/NotoSansJP-Regular.otf', async (route) => {
    await hold;
    await route.continue();
  });
  try {
    await page.reload();
    await page.waitForSelector('#desktop-viewport[data-phase="desktop"][data-ui-outline="loading"]');
    await page.locator('#desktop-line').fill('shell fps');
    await page.locator('#desktop-line').press('Enter');
    await page.waitForFunction(() =>
      document.querySelector('#desktop-transcript').textContent.includes('renderer')
    );
  } finally {
    release();
  }
  await page.waitForSelector('#desktop-viewport[data-ui-outline="ready"]');
  await page.unroute('**/fonts/NotoSansJP-Regular.otf');
  await page.route('**/fonts/NotoSansJP-Regular.otf', (route) => route.fulfill({ body: 'damaged' }));
  await page.reload();
  await page.waitForSelector('#desktop-viewport[data-phase="desktop"][data-ui-outline="fallback"]');
  assert(await page.locator('#desktop-line').isEnabled());
  await page.unroute('**/fonts/NotoSansJP-Regular.otf');
  await page.route('**/display.wasm.pack', (route) => route.fulfill({ body: 'damaged' }));
  await page.reload();
  await page.waitForSelector('#boot-choice:visible');
  assert(await page.locator('#desktop-line').isDisabled());
  await ctx.close();
  const plain = await browser.newPage();
  await plain.addInitScript(() => {
    Object.defineProperty(window, 'DecompressionStream', { value: undefined });
  });
  const raw = plain.waitForResponse((r) => new URL(r.url()).pathname.endsWith('/display.wasm'));
  await plain.goto(url);
  assert((await raw).ok());
  await plain.waitForSelector('#desktop-viewport[data-phase="desktop"]');
  console.log(
    JSON.stringify(
      {
        role: 'diagnostic_fallback',
        acceptance_eligible: false,
        release_proof: false,
        url,
        cold,
        warm,
        linuxDeferred: true,
        outlineDeferred: true,
        japanesePanelWhileLoading: true,
        damagedOutlineKeptDesktop: true,
        damagedPackedModuleRejected: true,
        rawWasmFallback: true
      },
      null,
      2
    )
  );
} finally {
  await browser.close();
}
