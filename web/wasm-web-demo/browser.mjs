// Start python3 dev.py demo in another terminal, then run this with Node.js.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';

const browser = await chromium.launch();
const origin = 'http://127.0.0.1:8080';
try {
  for (const width of [1240, 390, 320]) {
    const page = await browser.newPage({ viewport: { width, height: 880 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('response', response => { if (response.status() >= 400) errors.push(response.url()); });
    await page.route('**/*', route => {
      if (new URL(route.request().url()).origin === origin) return route.continue();
      errors.push('unexpected request: ' + route.request().url());
      return route.abort();
    });
    page.setDefaultTimeout(8000);
    await page.goto(origin);
    await page.locator('#save-plan:enabled').waitFor();
    const status = page.locator('#status-line');
    const count = page.locator('#input-count');
    await page.locator('#start-btn').click();
    await page.waitForFunction(() => parseInt(document.querySelector('#fps').textContent) > 0);
    assert.match(await status.textContent(), /running/);
    assert.ok(await page.locator('#fb').evaluate(canvas =>
      canvas.getContext('2d').getImageData(0, 0, 32, 32).data.some(value => value > 0)));
    await page.locator('#fb').click();
    assert.ok(Number(await count.textContent()) > 0);
    await page.locator('#reset-btn').click();
    assert.equal(await count.textContent(), '0');
    await page.keyboard.press('A');
    assert.equal(await count.textContent(), '1');
    await page.locator('#pause-btn').click();
    assert.match(await status.textContent(), /paused/);
    await page.locator('#start-btn').click();
    await page.locator('#save-plan').click();
    assert.match(await page.locator('#storage-state').textContent(), /saved/);
    const scroll = await page.evaluate(() => document.documentElement.scrollWidth);
    assert.equal(scroll, width, 'horizontal overflow at width ' + width);
    await page.waitForFunction(() => parseInt(document.querySelector('#fps').textContent) > 0);
    if (process.argv[2]) await page.screenshot({path: process.argv[2] + '/' + width + '.png', fullPage: true});
    await page.reload();
    await page.locator('#save-plan:enabled').waitFor();
    assert.equal(await page.locator('#storage-state').textContent(), 'saved');
    assert.deepEqual(errors, []);
    await page.close();
    console.log('OK', width);
  }
} finally {
  await browser.close();
}
