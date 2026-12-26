// Build a local fixture bundle with both https://localhost:18458 and
// wss://localhost:18458 in --browser-network-origin. No external host is used.
import assert from 'node:assert/strict';
import https from 'node:https';
import { readFileSync } from 'node:fs';
import { once } from 'node:events';
import { chromium, webkit, firefox } from 'playwright';
import { wsServer } from 'playwright-core/lib/utilsBundle';
const [base, engine, key, cert] = process.argv.slice(2);
const site = new URL(base).origin;
assert.equal(new URL(site).hostname, '127.0.0.1');
const hits = [];
const server = https.createServer(
  { key: readFileSync(key), cert: readFileSync(cert) },
  (req, res) => {
    hits.push(req.url);
    if (req.url !== '/no-cors')
      res.setHeader('Access-Control-Allow-Origin', site);
    if (req.url === '/redirect') {
      res.writeHead(302, { Location: 'https://localhost:18458/forbidden' });
    }
    res.end('Local Kagiroi HTTPS');
  }
);
const sockets = new wsServer({ server, path: '/echo' });
sockets.on('connection', (peer, req) => {
  hits.push(req.url);
  peer.on('message', (msg) => peer.send(msg));
});
const browser = await { chromium, webkit, firefox }[engine].launch();
try {
  server.listen(18458, '127.0.0.1');
  await once(server, 'listening');
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await page.goto(base);
  await page.keyboard.press('F2');
  await page.getByRole('link', { name: 'Linux 端末' }).click();
  await page.locator('#open').click();
  await page.locator('#command:enabled').waitFor({ timeout: 90000 });
  const code = [
    'import os',
    'def conn(dev,url):',
    ' fd=os.open("/dev/kagiroi/"+dev,os.O_RDWR)',
    ' try: os.write(fd,url.encode()); return fd',
    ' except: os.close(fd); raise',
    'h=conn("https","https://localhost:18458/data"); print(os.read(h,6)+os.read(h,64)); os.close(h)',
    's=conn("websocket","wss://localhost:18458/echo"); os.write(s,b"browser socket"); print(os.read(s,64)); os.close(s)',
    'for url in ["https://127.0.0.1:18458/denied","http://localhost:18458/data","https://localhost:18458/no-cors","https://localhost:18458/redirect"]:',
    ' try: os.close(conn("https",url)); print("unexpected permission")',
    ' except OSError as e: print(e.errno)'
  ].join('\n');
  const line = "/usr/bin/python3 -c 'exec(" + JSON.stringify(code) + ")'";
  await page.locator('#command').fill(line);
  await page.locator('#run').click();
  await page.locator('#command:enabled').waitFor({ timeout: 60000 });
  const output = (await page.locator('#output').textContent())
    .split(line + '\n')
    .at(-1);
  assert.equal(
    output.trim(),
    "b'Local Kagiroi HTTPS'\nb'browser socket'\n13\n13\n5\n5"
  );
  assert.deepEqual(hits, ['/data', '/echo', '/no-cors', '/redirect']);
  console.log(
    JSON.stringify({
      browser: browser.version(),
      https: true,
      wss: true,
      cors: true,
      denied: true,
      redirect_blocked: true,
      hits,
      role: 'diagnostic_fallback',
      acceptance_eligible: false,
      release_proof: false
    })
  );
} finally {
  await browser.close();
  for (const peer of sockets.clients) peer.terminate();
  sockets.close();
  server.closeAllConnections();
  server.close();
}
