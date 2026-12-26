// Independent two-snapshot browser witness for a content-addressed Dawn package.
// The page runs without the public-candidate driver's Worker, Wasm or storage hooks.
import { chromium, webkit } from 'playwright';
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { readBootPageBinding } from './full-boot-page-binding.mjs';

const [entry, name, output] = process.argv.slice(2);
const engine = { chromium, webkit }[name];
if (!entry || !engine || !output) throw Error('usage: full-boot-witness.mjs <public-url> <chromium|webkit> <new-record.json>');

const browser = await engine.launch({ channel: name === 'chromium' ? 'chromium' : undefined });
try {
  const modes = {};
  let directory;
  for (const mode of ['normal', 'recovery']) {
    const context = await browser.newContext({ viewport: { width: 1152, height: 900 }, serviceWorkers: 'block' });
    try {
      const origin = new URL(entry).origin;
      await context.route('**/*', route => new URL(route.request().url()).origin === origin ? route.continue() : route.abort('blockedbyclient'));
      const page = await context.newPage();
      await page.goto(mode === 'normal' ? entry : directory + '?boot=recovery#dawn');
      await page.locator('#desktop-line:enabled').waitFor();
      const binding = await page.evaluate(readBootPageBinding);
      assert.equal(new URL(binding.directory).origin, origin);
      if (directory) assert.equal(binding.directory, directory); else directory = binding.directory;
      const snapshot = async () => JSON.parse(await page.locator('#boot-record').textContent());
      const before = await snapshot();
      await page.keyboard.press('F2');
      await page.getByRole('link', { name: 'Kagiroi アプリ' }).click();
      await page.locator('#native-program').selectOption('hello_world');
      await page.locator('#native-run').click();
      await page.waitForFunction(() => document.querySelector('#native-status')?.textContent === '終了コード 0');
      const stdout = await page.locator('#native-output').textContent();
      assert.equal(stdout, 'Hello from Kagiroi User Space!\n');
      modes[mode] = { binding, before, after: await snapshot(), program: 'hello_world', stdout, exit: 0 };
    } finally { await context.close(); }
  }
  await writeFile(output, JSON.stringify({
    schema: 'kagiroi.browser_full_boot_observation.v1', role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false,
    browser: { engine: name, version: browser.version() }, modes,
  }, null, 2) + '\n', { flag: 'wx' });
} finally { await browser.close(); }
