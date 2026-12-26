// Local functional diagnostics. Each browser context starts without guest state.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { chromium, webkit, firefox } from 'playwright';
const [url, engineName = 'chromium'] = process.argv.slice(2);
if (!url) throw Error('Pass the local Dawn URL');
const engine = { chromium, webkit, firefox }[engineName];
const browser = await engine.launch({channel:engine===chromium?'chromium':undefined});
const result = {
  role: 'diagnostic_fallback',
  acceptance_eligible: false,
  release_proof: false,
  browser: browser.version(),
  tests: []
};
try {
  const page = await browser.newPage({viewport:{width:1280,height:720}}),
    errors = [],
    requests = [];
  page.on('pageerror', (err) => errors.push(err.message));
  page.on('request', (r) => requests.push(r.url()));
  await page.goto(url);
  await page.locator('#desktop-line:enabled').waitFor({state:'attached'});
  await page.keyboard.press('F2');
  await page.getByRole('link', { name: 'Linux 端末' }).click();
  const command = page.locator('#command');
  const startedAt = performance.now();
  await page.locator('#open').click();
  await page.locator('#command:enabled').waitFor({ timeout: 90000 });
  result.shell_ready_ms = Math.round(performance.now() - startedAt);
  async function send(line, expect) {
    const previous = await page.locator('#output').textContent();
    await command.fill(line);
    await page.locator('#run').click();
    await page.waitForFunction(
      () => document.querySelector('#command').disabled === false,
      null,
      { timeout: 30000 }
    );
    const output = (await page.locator('#output').textContent()).slice(
      previous.length + line.length + 3
    );
    assert.match(output, expect);
    return output;
  }
  await send('printf "%s\\n" "$BASH_VERSION"', /^5\./);
  result.tests.push('boot-image-bash');
  await send(
    'export WORK=Kagiroi; cd /etc; printf "%s\\n" "$PWD"',
    /^\/etc\n$/
  );
  await page.keyboard.press('F2');
  await page.getByRole('link', { name: 'メモ', exact: true }).click();
  await page.getByLabel('作業メモ').fill('Linux 端末と並行して編集');
  await page.keyboard.press('F2');
  await page.getByRole('link', { name: 'Linux 端末' }).click();
  await send('printf "%s %s\\n" "$WORK" "$PWD"', /^Kagiroi \/etc\n$/);
  result.tests.push('same-shell-cwd-and-environment');
  assert.equal(
    await page.getByLabel('作業メモ').inputValue(),
    'Linux 端末と並行して編集'
  );
  result.tests.push('same-dawn-workspace-retains-shell-and-note');
  await send(
    "printf '3\\n7\\n' | /usr/bin/gawk '{ s+=$1 } END { print s }'",
    /^10\n$/
  );
  result.tests.push('native-elf-pipe-fork-exec-wait');
  await send(
    'printf "%s\\n" "$WORK" > /tmp/dawn-note; read -r line < /tmp/dawn-note; printf "%s\\n" "$line"',
    /^Kagiroi\n$/
  );
  result.tests.push('temporary-file-read-after-write');
  await send(
    'while IFS= read -r line; do case "$line" in PRETTY_NAME=*) printf \'%s\\n\' "$line";; esac; done < /etc/os-release',
    /^PRETTY_NAME=.+Debian/
  );
  result.tests.push('native-rootfs-file');
  await send(
    "/usr/bin/python3 -c 'import sys, bisect; print(sys.version_info.major, bisect.bisect_right([1,2,3],2), sum(range(10001)))'",
    /^3 2 50005000\n$/
  );
  result.tests.push('rootfs-cpython-standard-library');
  await send(
    `/usr/bin/python3 -c 'import _socket as s; a=s.socket(2,2); b=s.socket(2,2); a.bind(("127.0.0.1",0)); b.sendto(b"Kagiroi",a.getsockname()); data,peer=a.recvfrom(64); a.sendto(data.upper(),peer); print(b.recvfrom(64)[0].decode())'`,
    /^KAGIROI\n$/
  );
  result.tests.push('rootfs-cpython-networkos-udp-roundtrip');
  await page.keyboard.press('F2');
  await page.locator('#native-tab').click();
  await page.locator('#native-program').selectOption('codex_app_server');
  await page.locator('#native-run').click();
  await page.locator('#native-datagram:visible').waitFor();
  await page.keyboard.press('F2');
  await page.locator('#linux-tab').click();
  const nativeReply=await send(
    `/usr/bin/python3 -c 'import socket; s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); s.bind(("127.0.0.1",25012)); s.settimeout(5); s.sendto(b"version",("127.0.0.1",12080)); data,peer=s.recvfrom(960); print(peer[0],peer[1]); print(data.decode(),end="")'`,
    /^127\.0\.0\.1 12080\n/
  );
  assert.equal(JSON.parse(nativeReply.slice(nativeReply.indexOf('\n')+1)).version,'kagiroi-codex-app-server-v2');
  await page.keyboard.press('F2');
  await page.locator('#native-tab').click();
  await page.locator('#native-stop').click();
  await page.locator('#native-datagram').waitFor({state:'hidden'});
  await page.keyboard.press('F2');
  await page.locator('#linux-tab').click();
  await send(
    `/usr/bin/python3 -c 'import _socket as s; a=s.socket(2,2); a.bind(("127.0.0.1",12080)); print(a.getsockname()[1])'`,
    /^12080\n$/
  );
  result.tests.push('rootfs-python-to-native-app-server-and-port-reclamation');
  const beforeHold=await page.locator('#output').textContent();
  await command.fill(`/usr/bin/python3 -c 'import _socket as s,sys; a=s.socket(2,2); a.bind(("127.0.0.1",12080)); print("port-held",flush=True); sys.stdin.readline(); print("port-released")'`);
  await page.locator('#run').click();
  await page.waitForFunction(n=>document.querySelector('#output').textContent.slice(n).includes('\nport-held\n'),beforeHold.length);
  await page.keyboard.press('F2');
  await page.locator('#native-tab').click();
  await page.locator('#native-run').click();
  await page.waitForFunction(()=>document.querySelector('#native-status').textContent==='同じタブで通信ポートを確保できません。');
  assert.equal(await page.locator('#native-datagram').isVisible(),false);
  await page.keyboard.press('F2');
  await page.locator('#linux-tab').click();
  await send('release',/^port-released\n$/);
  result.tests.push('linux-owned-port-rejects-native-binding');
  const events = await readFile(new URL('../tests/linux-events.py', import.meta.url));
  await send("/usr/bin/python3 -c 'exec(bytes.fromhex(\"" + events.toString('hex') + "\"))'", /^linux-events-ok\n$/);
  result.tests.push('rootfs-epoll-eventfd-once-rearm-and-close');
  const reserved = await page.evaluate(async () => {
    const base = new URL('./', location.href);
    const { AddressSpace } = await import(new URL('linux/machine.mjs', base));
    const { JitHost } = await import(new URL('kwemu-jit.mjs', base));
    let memory;
    const jit = new JitHost({ memory: () => memory, memory64: () => false });
    const { instance } = await WebAssembly.instantiateStreaming(fetch(new URL('cpu.wasm', base)), { unkernel: jit.imports() });
    memory = instance.exports.memory;
    jit.attach(instance.exports);
    const mem = new AddressSpace(instance, () => 256 * 1024 * 1024);
    const start = 0x30000000, length = 128 * 1024 * 1024, last = start + length - 4096;
    const before = memory.buffer.byteLength;
    mem.reserve(start, length);
    const after = memory.buffer.byteLength;
    const rejects = (fn, errno) => {
      try { fn(); return false; } catch (e) { return e.errno === errno; }
    };
    const results = [before === after, rejects(() => mem.read(last, 1), 14)];
    mem.protect(last, 4096, 3);
    results.push(mem.read(last, 1)[0] === 0);
    mem.write(last, Uint8Array.of(67));
    mem.protect(last, 4096, 0);
    results.push(rejects(() => mem.write(last, Uint8Array.of(1)), 14));
    mem.protect(last, 4096, 1);
    results.push(mem.read(last, 1)[0] === 67, rejects(() => mem.write(last, Uint8Array.of(1)), 14));
    mem.reserve(last, 4096);
    mem.protect(last, 4096, 1);
    results.push(mem.read(last, 1)[0] === 0);
    mem.unmap(start, length);
    results.push(mem.permissions.size === 0, rejects(() => mem.protect(start, 4096, 1), 12));
    const { MemoryFile } = await import(new URL('linux/unix-display.mjs', base));
    const file = new MemoryFile('shared-seals', { bytes: 0 }, true);
    file.retain();
    file.resize(4096);
    mem.map(start, 4096, 3, true);
    file.map(mem, start, 4096);
    results.push(rejects(() => file.addSeals(8), 16));
    mem.write(start, Uint8Array.of(89));
    file.resize(8192);
    file.put(4096, Uint8Array.of(37));
    results.push(file.read(0, 1)[0] === 89, file.read(4096, 1)[0] === 37);
    mem.unmap(start, 4096);
    file.addSeals(8);
    mem.map(start, 8192, 1, true);
    file.map(mem, start, 8192);
    results.push(mem.read(start+4096,1)[0]===37);
    results.push(rejects(() => mem.protect(start, 4096, 3), 13));
    mem.unmap(start, 8192);
    file.release();
    return results;
  });
  assert(reserved.every(Boolean));
  result.tests.push('cpu-reservation-fault-permissions-and-release');
  await send('/usr/bin/gtk4-demo --version', /^gtk4-demo 4\.8\.3\n$/);
  result.tests.push('rootfs-gtk4-dynamic-loader-and-poll');
  const guest = await readFile(
    new URL('../tests/linux-wayland.py', import.meta.url)
  );
  // At 1280 × 720 Dawn keeps the terminal in the first row. Observe the
  // external app row below it, once the tool window has dissolved over it.
  async function windowsCard() {
    const shot = async () => (await page.screenshot({clip:{x:936,y:417,width:326,height:20}})).toString('base64');
    for (let last = await shot(), next;; last = next) {
      await page.waitForTimeout(150);
      if ((next = await shot()) === last) return next;
    }
  }
  async function waitCard(previous,equal) {
    const deadline=performance.now()+7000;
    while (performance.now()<deadline) if ((await windowsCard()===previous)===equal) return;
    throw Error('Window card did not reflect the current Wayland surface');
  }
  await page.locator('#close-tool').click();
  await page.locator('#tool-window').waitFor({state:'hidden'});
  const emptyWindows = await windowsCard();
  await page.keyboard.press('F2');
  await page.locator('#linux-tab').click();
  const guestResult = send(
    '/usr/bin/python3 -c \'exec(bytes.fromhex("' +
      guest.toString('hex') +
      '"))\'',
    /^ELF waiting for pointer\nELF Wayland buffer released\n$/
  );
  const deliverPointer = async () => {
    await page.waitForFunction(() => document.getElementById('output').textContent.endsWith('ELF waiting for pointer\n'));
    await page.locator('#close-tool').click();
    await page.locator('#tool-window').waitFor({state:'hidden'});
    await page.locator('#last-window').waitFor({state:'visible'});
    await waitCard(emptyWindows,false);
    const canvas = page.locator('#wayland-frame');
    // Make the two guest pixels independently addressable on browsers that
    // round desktop pointer coordinates to whole CSS pixels.
    await canvas.evaluate(c => { c.style.width='160px'; c.style.height='80px'; });
    await canvas.scrollIntoViewIfNeeded();
    const box = await canvas.evaluate(c => {
      const b = c.getBoundingClientRect();
      return {x:b.left+c.clientLeft, y:b.top+c.clientTop, width:c.clientWidth, height:c.clientHeight};
    });
    await page.mouse.click(box.x + box.width * 0.25, box.y + box.height * 0.5);
    await page.mouse.click(box.x + box.width * 0.75, box.y + box.height * 0.5);
  };
  await Promise.all([guestResult, deliverPointer()]);
  await page.locator('#wayland-frame').evaluate(c => { c.style.width=''; c.style.height=''; });
  await page.locator('#last-window').waitFor({state:'hidden'});
  await waitCard(emptyWindows,true);
  await page.keyboard.press('F2');
  await page.locator('#linux-tab').click();
  result.tests.push('browser-pointer-through-native-wayland-seat','live-elf-window-on-dawn-and-close');
  const rgba = await page.locator('#wayland-frame').evaluate((canvas) => {
    const copy = document.createElement('canvas');
    copy.width = canvas.width;
    copy.height = canvas.height;
    const ctx = copy.getContext('2d');
    ctx.drawImage(canvas, 0, 0);
    return [...ctx.getImageData(0, 0, copy.width, copy.height).data];
  });
  assert.deepEqual(rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
  assert.equal(await page.locator('#wayland-frame').getAttribute('aria-label'), 'Kagiroi Linux pixels');
  result.tests.push('rootfs-elf-unix-display-shared-fd-closed-before-commit');
  const threading = [
    'import _thread as t,os,time',
    'lock=t.allocate_lock(); lock.acquire(); tl=t._local(); tl.value=7; result=[]; r,w=os.pipe()',
    'def child():',
    ' tl.value=21; result.append((os.getpid(),t.get_native_id())); os.write(w,bytes([tl.value])); lock.release()',
    'lead=t.get_native_id(); t.start_new_thread(child,()); print(os.read(r,1)[0],lock.acquire(True,3),tl.value,os.getpid()==result[0][0],lead!=result[0][1]); print(lock.acquire(True,0.01)); time.sleep(0.01)'
  ].join('\n');
  await send(
    "/usr/bin/python3 -c 'exec(" + JSON.stringify(threading) + ")'",
    /^21 True 7 True True\nFalse\n$/
  );
  result.tests.push('rootfs-pthread-tls-futex-deadline-shared-fds');
  await send(
    `/usr/bin/python3 -c 'import _thread as t,os,time; r,w=os.pipe(); t.start_new_thread(lambda:(time.sleep(0.02),os._exit(37)),()); os.read(r,1)'; printf "%d\\n" "$?"`,
    /^37\n$/
  );
  result.tests.push('rootfs-exit-group-interrupts-blocked-pipe');
  await send(
    `/usr/bin/python3 -c 'import _thread as t,os,time; t.start_new_thread(lambda:os.execl("/bin/sh","sh","-c","exit 29"),()); time.sleep(60)'; printf "%d\\n" "$?"`,
    /^29\n$/
  );
  result.tests.push('exec-from-secondary-thread-replaces-blocked-leader');
  const udpErrors = [
    'import _socket as s',
    'a=s.socket(2,2); a.bind(("127.0.0.1",0)); addr=a.getsockname(); b=s.socket(2,2)',
    'for action in [lambda:b.bind(addr),lambda:a.recvfrom(16,64),lambda:b.sendto(b"x",("192.0.2.1",9)),lambda:b.sendto(b"x"*65508,addr)]:',
    ' try: action()',
    ' except OSError as error: print(error.errno)',
    'a.close(); b.bind(addr); print(b.getsockname()==addr)'
  ].join('\n');
  await send(
    `/usr/bin/python3 -c 'exec(${JSON.stringify(udpErrors)})'`,
    /^98\n11\n101\n90\nTrue\n$/
  );
  result.tests.push('networkos-bind-conflict-nonblocking-route-size-and-close');
  await send(
    '/usr/bin/python3 -c \'import os; os.mkdir("/tmp/dir"); f=open("/tmp/dir/a","w+"); f.write("source"); f.flush(); os.rename("/tmp/dir/a","/tmp/dir/b"); os.unlink("/tmp/dir/b"); f.seek(0); print(f.read(),len(os.listdir("/tmp/dir")))\'',
    /^source 0\n$/
  );
  result.tests.push('linuxcompat-workspace-open-handle-survives-rename-unlink');
  const openFlags = [
    'import os',
    'os.mkdir("/tmp/open-flags")',
    'path="/tmp/open-flags/file"; open(path,"w").close()',
    'os.close(os.open("/tmp/open-flags", os.O_DIRECTORY | os.O_NOFOLLOW))',
    'os.close(os.open(path, 0o400000)); print("opened")', // AArch64 O_LARGEFILE.
    'for flags in [os.O_DIRECTORY, os.O_DIRECT]:',
    ' try: os.close(os.open(path,flags)); print("unexpected success")',
    ' except OSError as error: print(error.errno)',
  ].join('\n');
  await send(
    `/usr/bin/python3 -c 'exec(${JSON.stringify(openFlags)})'`,
    /^opened\n20\n22\n$/
  );
  result.tests.push('linuxcompat-aarch64-directory-largefile-direct-flags');

  await send(
    "/usr/bin/python3 -c 'print(\"x\"*200000)' | /usr/bin/gawk '{print length($0)}'",
    /^200000\n$/
  );
  result.tests.push('shared-libos-pipe-backpressure');

  // Each basic command has its own tests in apps/commands. Here they meet the
  // files, pipes, processes and signals of this terminal.
  await send(
    'cd /tmp; mkdir -p 作業/中; printf "b\\na\\nb\\n" > "作業/あ い.txt"; cp 作業/*.txt c.txt; ls 作業 c*; cat 作業/あ*',
    /^c\.txt\n\n作業:\nあ い\.txt\n中\nb\na\nb\n$/
  );
  await send(
    'sort c.txt | uniq -c | sed "s/^ *//"; grep -n b c.txt; wc -l < c.txt; echo "* b" \'*\' >> c.txt; tail -n 1 c.txt',
    /^1 a\n2 b\n1:b\n3:b\n3\n\* b \*\n$/
  );
  await send(
    'find 作業 -name "*.txt" -exec head -n 1 {} \\;; seq 3 | xargs -n 2 basename 2>&1 | wc -l; ls -l c.txt | grep -c "$(date +%F)"',
    /^b\n2\n1\n$/
  );
  result.tests.push('basic-commands-files-names-pipes-and-child-processes');
  await send('cat ない.txt; echo $?; rm /etc/passwd; df; echo $?',
    /^cat: ない\.txt: 見つかりません\n1\nrm: \/etc\/passwd: 書き込めない場所です\ndf: .*ディスクがない.*\n1\n$/);
  result.tests.push('basic-commands-say-why-they-fail');
  await page.locator('#linux-commands summary').click();
  const offered = await page.locator('#linux-commands dt').allTextContents();
  assert(offered.includes('ls') && !offered.includes('df') && offered.length > 30);
  await command.fill('cat c.txt | gr');
  await command.press('Tab');
  assert.equal(await command.inputValue(), 'cat c.txt | grep ');
  result.tests.push('basic-commands-offered-and-completed');
  await page.locator('#linux-commands summary').click();
  await page.locator('#clear').click();
  await send('seq 100000000', /\n出力が 1 MiB に達したので、実行を止めました。\n\n?$/);
  await page.locator('#clear').click();
  await command.fill('while :; do seq 300; sleep 0.05; done');
  await page.locator('#run').click();
  await page.waitForFunction(() => document.querySelector('#output').textContent.length > 5000);
  await page.keyboard.press('Control+c');
  await page.locator('#command:enabled').waitFor({ timeout: 5000 });
  await send('echo $? $WORK $PWD', /^130 Kagiroi \/tmp\n$/);
  result.tests.push('large-output-and-interrupt-return-to-the-same-shell');

  await page.locator('#terminal-controls details:has(#identity) summary').click();
  const nativeIdentity = await page.locator('#identity').innerText();
  assert.match(nativeIdentity, /[0-9a-f]{64}/);
  result.identity = nativeIdentity;
  const compiled = Number.parseInt(
    await page.locator('#jit').textContent(),
    10
  );
  assert(compiled > 0, 'no guest blocks were translated to Wasm');
  result.translated_blocks = compiled;
  result.tests.push('user-instruction-jit');
  await command.fill('exit 7');
  await page.locator('#run').click();
  await page.waitForFunction(
    () =>
      document.querySelector('#linux-status').textContent ===
      'シェルの終了コード 7'
  );
  result.tests.push('real-shell-exit');
  await page.locator('#open').click();
  await page.locator('#gtk-demo:enabled').waitFor({timeout:90000});
  await page.getByRole('button', {name:'GTK Demo を開く'}).click();
  const gtk = page.locator('#wayland-frame[aria-label="GTK Demo"]');
  await gtk.waitFor({timeout:150000});
  await gtk.scrollIntoViewIfNeeded();
  const frame = await gtk.evaluate(c => ({width:c.width, height:c.height, image:c.toDataURL()}));
  assert(frame.width > 32 && frame.height > 32);
  const area = await gtk.boundingBox();
  assert(area);
  await page.mouse.click(area.x + area.width * 0.16, area.y + area.height * 0.195);
  await page.waitForFunction(first => {
    const window = document.getElementById('wayland-frame');
    return window.getAttribute('aria-label') === 'Application Class' && window.toDataURL() !== first;
  }, frame.image, {timeout:30000});
  await page.locator('#linux-stop').click();
  await page.locator('#open:enabled').waitFor();
  result.tests.push('rootfs-gtk4-launch-click-select-and-stop');
  assert.deepEqual(errors, []);
  const origin = new URL(url).origin;
  assert(requests.every((u) => new URL(u).origin === origin));
  assert(!requests.some((u) => u.includes('qemu-system')));
  result.tests.push('origin-local-no-system-emulator');

  await page.route('**/rootfs.cpio', (route) =>
    route.fulfill({
      contentType: 'application/octet-stream',
      body: 'wrong boot archive'
    })
  );
  await page.locator('#open').click();
  await page.waitForFunction(
    () =>
      !document.querySelector('#open').disabled &&
      document.querySelector('#command').disabled
  );
  assert.doesNotMatch(
    await page.locator('#linux-status').textContent(),
    /入力待ち/
  );
  result.tests.push('reject-replaced-boot-archive');
  console.log(JSON.stringify(result, null, 2));
} finally {
  await browser.close();
}
