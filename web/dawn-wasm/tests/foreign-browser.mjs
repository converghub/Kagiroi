// Use the registered Dawn application sheet with real PE, ELF and KEX artifacts.
import assert from 'node:assert/strict';
import {mkdir, mkdtemp, readFile} from 'node:fs/promises';
import {resolve} from 'node:path';
import {chromium,firefox,webkit} from 'playwright';

const [, , url,engine,dir,work,kex,filters,hosted64,dllDir,elfDir,hostedPE,pngDir,drawings,tools,libc,ctype] = process.argv;
const entry = new URL(url);
assert.match(entry.href,/^http:\/\/127\.0\.0\.1:\d+\/[a-f0-9]{64}\/$/);
await mkdir(dir);
const launch = {timeout:30000};
if (engine === 'chromium') launch.channel = 'chromium';
if (engine === 'firefox' && process.platform === 'darwin') {
  const home = await mkdtemp(resolve(dir,'fx-'));
  launch.env = {HOME:home,CFFIXED_USER_HOME:home,TMPDIR:home+'/'};
  for (const key of ['PATH','USER','LOGNAME','LANG','LC_ALL','TZ'])
    if (process.env[key]) launch.env[key] = process.env[key];
}
const browser = await ({chromium,webkit,firefox})[engine].launch(launch);
const result = {role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
  direct_merge:false,engine,version:browser.version(),bundle:entry.pathname.split('/')[1],
  completed:false,errors:[],outside:0,steps:[]};
const deadline = setTimeout(()=>browser.close(),180000);
const context = await browser.newContext({locale:'ja-JP',reducedMotion:'reduce',serviceWorkers:'block',
  viewport:{width:1360,height:920},acceptDownloads:true});
await context.route('**/*',async route=>{
  const r = route.request();
  if (new URL(r.url()).origin === entry.origin && ['GET','HEAD'].includes(r.method())) return route.continue();
  result.outside++;
  await route.abort();
});
await context.routeWebSocket('**/*',socket=>{ result.outside++; socket.close(); });
context.on('page',p=>p.on('pageerror',error=>result.errors.push(error.message)));
const page = await context.newPage();
page.setDefaultTimeout(10000);
const get = id=>page.locator('#foreign-'+id);
const click = id=>get(id).click();
const wait = text=>get('status').filter({hasText:text}).waitFor({timeout:50000});
const capture = name=>page.screenshot({path:resolve(dir,name+'.png')});
const metrics = ()=>get('metrics').innerText();
const selection = (name,buffer)=>get('file').setInputFiles({name,mimeType:'application/octet-stream',buffer});
const checkOutput = async expected=>{
  await wait('終了コード 0');
  assert.equal(await get('output').textContent(),expected);
  return metrics();
};
try {
  const exe = await readFile(resolve(work,'app/notes.exe'));
  const elf = await readFile(resolve(work,'work/notes.elf'));
  const hosted = await readFile(resolve(work,'work/hosted.elf'));
  const expected = await readFile(resolve(work,'work/expected'),'utf8');
  const signed = await readFile(kex);
  await page.goto(url+'#native');
  await page.locator('#native-file:enabled').waitFor({timeout:35000});
  assert.ok(await page.locator('#boot-record').evaluate(n=>JSON.parse(n.textContent).operable));
  await page.locator('#native-file').click();

  await selection('summary.elf',exe);
  await wait('Win32 コンソール');
  assert.match(await get('format').textContent(),/PE32 /);
  await click('run');
  result.windows=await checkOutput(expected);
  assert.match(result.windows,/Win32 互換.*命令.*API/);
  result.steps.push('read PE by bytes, ran via libOS and matched console output');
  await capture('windows');

  await selection('summary.exe',elf);
  await wait('静的リンク');
  assert.match(await get('format').textContent(),/ELF64/);
  await click('compare');
  await wait('12 回の出力が一致');
  assert.equal(await get('output').textContent(),expected);
  result.comparison=await metrics();
  result.steps.push('inverted ELF interpreter and JIT timings with exact output');
  await capture('linux');
  await click('run');
  result.linux=await checkOutput(expected);
  assert.match(result.linux,/変換失敗 0/);
  await get('input').fill('new');
  assert.equal(await get('output').textContent(),'');
  assert.equal(await get('run').innerText(),'実行');
  result.steps.push('input edit cleared optimization');

  await selection('summary-linux',hosted);
  await wait('共有ライブラリ');
  assert.ok(await get('compare').isHidden());
  const note='読みかけ 🌏\n- [ ] 本\n\t- [X] 花\n';
  await get('input').fill(note);
  await click('run');
  result.dynamic=await checkOutput('3 行  '+Array.from(note).length+' 文字\n未完了 1 件  完了 1 件\n');
  result.steps.push('hosted C++ AArch64 Linux with libc and original UTF-8 stdin');
  assert.doesNotMatch(result.dynamic,/未対応/);
  await capture('hosted');

  await selection('threads',await readFile(resolve(work,'work/threads.elf')));
  await wait('共有ライブラリ');
  await click('run');
  result.threads=await checkOutput('preempted, resumed, independent TLS\n');
  assert.doesNotMatch(result.threads,/未対応/);
  result.steps.push('real pthread preemption and rseq abort with independent TLS');

  if (filters) {
    // One text filter built from the same source for both AMD64 ABIs. Do
    // not use textarea normalization for byte-level checks (x64-cpu.mjs).
    result.legacy={};
    for (const [file,label] of [['i686.exe','Win32 コンソール'],['aarch64.elf','Linux 静的リンク']]) {
      await selection(file,await readFile(resolve(filters,file)));
      await wait(label);
      assert.ok(await get('input').isVisible());
      const text='a'.repeat(96)+'🌏日本語\n- [ ] coffee\n';
      await get('input').fill(text);
      await click('run');
      result.legacy[file]=await checkOutput(text.replace(/[a-z]/g,c=>c.toUpperCase()));
      await get('input').fill('');
      await click('run');
      await checkOutput('');
      result.steps.push(file+' stream split in UTF-8, repeated reads and explicit EOF');
    }
    result.x64={};
    const input='hello from Dawn  ·  あした 🌏  abcXYZ\n'.repeat(1280);
    const upper=input.replace(/[a-z]/g,c=>c.toUpperCase());
    for (const [ext,label] of [['elf','Linux 静的リンク'],['exe','Win64 コンソール']]) {
      const filter=await readFile(resolve(filters,'x86_64.'+ext));
      await selection('example.'+(ext==='elf'?'exe':'elf'),filter);
      await wait(label);
      assert.match(await get('format').textContent(),/x86-64/);
      assert.ok(await get('input').isVisible());
      await get('input').fill(input);
      await click('compare');
      await wait('12 回の出力が一致');
      assert.equal(await get('output').textContent(),upper);
      const comparison=await metrics();
      assert.match(comparison,/命令再利用/);
      const selected=await get('run').innerText();
      await capture('x64-'+ext);
      await click('run');
      const next=await checkOutput(upper);
      assert.ok(next.startsWith(selected==='実行'?'逐次実行':selected.split('で')[0]));
      await get('input').fill('abc');
      assert.equal(await get('run').innerText(),'実行');
      assert.equal(await get('output').textContent(),'');
      await click('run');
      assert.match(await checkOutput('ABC'),/^逐次実行/);
      result.x64[ext]={comparison,selected,next};
      result.steps.push('x86-64 '+ext+' preflight, comparison, replay and changed input');
    }
  }
  if (hosted64) {
    await selection('メモ集計',await readFile(hosted64));
    await wait('Linux 静的リンク');
    assert.match(await get('format').textContent(),/x86-64/);
    await get('input').fill(note);
    await click('compare');
    await wait('12 回の出力が一致');
    assert.equal(await get('output').textContent(),'3 行  '+Array.from(note).length+' 文字\n未完了 1 件  完了 1 件\n');
    result.hosted64=await metrics();
    assert.doesNotMatch(result.hosted64,/未対応/);
    result.steps.push('x86-64 musl hosted C++ iostream on memo text');
    await capture('x64-notes');
  }
  if (dllDir || elfDir) {
    assert.ok(dllDir && elfDir);
    for (const [source,main,label,dep,leaf] of [
      [dllDir,'dll-main.exe','Win64 コンソール','layer.dll','letters.dll'],
      [elfDir,'pie.elf','Linux 共有ライブラリ','liblines.so','libletters.so.1']
    ]) {
      const choose=(...names)=>get('libraries').setInputFiles(names.map(name=>resolve(source,name)));
      const missing=async name=>{
        await wait(new RegExp('「'+name.replaceAll('.','\\.')+'」が必要','i'));
        assert.ok(await get('run').isHidden() && await get('compare').isHidden());
        assert.ok(await get('add').isEnabled());
        assert.equal(await get('output').textContent(),'');
        assert.equal(await metrics(),'');
      };
      await selection(main,await readFile(resolve(source,main)));
      await missing(dep);
      assert.equal(await get('collection').locator('button').count(),0);
      await choose(dep);
      await missing(leaf);
      await choose(leaf);
      await wait(label);
      assert.equal(await get('collection').locator('button').count(),2);
      const checks=await get('window').locator('dd').allTextContents();
      assert.ok(checks.length===4 && checks.slice(1).every(id=>/^[a-f\d]{64}$/.test(id)));
      const input='旅の計画\nSend report 月曜 🌏\n';
      const output='旅の計画\nSEND REPORT 月曜 🌏\n';
      await get('input').fill(input);
      await click('compare');
      await wait('12 回の出力が一致');
      assert.equal(await get('output').textContent(),output);
      await capture('linked-'+main);
      await choose(dep);
      await wait('同じ名前');
      assert.equal(await get('collection').locator('button').count(),2);
      assert.equal(await get('output').textContent(),'');
      await click('run');
      await checkOutput(output);
      await click('remove-1');
      await missing(leaf);
      await click('remove-0');
      await missing(dep);
      await choose(leaf,dep);
      await wait(label);
      assert.equal(await get('input').inputValue(),input);
      assert.equal(await get('run').innerText(),'実行');
      await click('run');
      await checkOutput(output);
      await page.setViewportSize({width:390,height:844});
      await get('window').locator('summary').click();
      assert.ok(await get('window').evaluate(n=>n.scrollWidth<=n.clientWidth+1));
      await capture('linked-small-'+main);
      await get('window').locator('summary').click();
      await page.setViewportSize({width:1360,height:920});
      result.steps.push(main+' dependency hints, digests, compare, duplicate, remove and reverse order batch');
    }
  }
  if (pngDir || drawings || tools || libc || ctype) {
    assert.ok(pngDir && drawings && tools && libc && ctype);
    await selection('図面比較.exe',await readFile(resolve(pngDir,'cpp-png.exe')));
    await wait(/「libpng16-16\.dll」が必要/i);
    await get('libraries').setInputFiles(['libpng16-16.dll','zlib1.dll'].map(s=>resolve(pngDir,s)));
    await wait('Win64 コンソール');
    assert.ok(await get('locale').isHidden());
    const before=resolve(drawings,'before.png'),after=resolve(drawings,'after.png');
    await get('file-input').setInputFiles([before,after]);
    await get('pass-1').waitFor();
    await get('file-input').setInputFiles(before);
    await wait('同名の入力');
    assert.equal(await get('files').locator('strong').count(),2);
    await get('files').locator('canvas:visible').nth(1).waitFor();
    await click('pass-0');
    await click('pass-1');
    assert.equal(await get('arg-0').inputValue(),'before.png');
    assert.equal(await get('arg-1').inputValue(),'after.png');
    await click('run');
    result.preview=await checkOutput('変更 264 画素\r\n');
    const image=get('binary').locator('canvas:visible');
    await image.waitFor();
    assert.deepEqual(await image.evaluate(n=>[n.width,n.height]),[180,116]);
    await get('download').scrollIntoViewIfNeeded();
    await capture('preview');
    const download=page.waitForEvent('download');
    await click('download');
    const png=await download;
    assert.equal(png.suggestedFilename(),'kagiroi-output.png');
    const saved=resolve(dir,'output.png');
    await png.saveAs(saved);
    const expected=await readFile(resolve(drawings,'marked.png'));
    assert.ok((await readFile(saved)).equals(expected));
    await page.setViewportSize({width:390,height:844});
    await get('download').scrollIntoViewIfNeeded();
    await capture('preview-small');
    assert.ok(await get('window').evaluate(n=>n.scrollWidth<=n.clientWidth+1));
    await page.setViewportSize({width:1360,height:920});
    await click('detach-0');
    assert.ok(await get('binary').isHidden());
    assert.equal(await get('arg-0').inputValue(),'before.png');
    await click('run');
    await wait('終了コード 2');
    assert.ok(await get('binary').isHidden());
    result.steps.push('selected two PNGs for a Win64 application, saved exact delta and revoked one input');

    await selection('wc',await readFile(resolve(tools,'wc')));
    await wait(/」が必要/);
    await get('libraries').setInputFiles(['libc.so.6','ld-linux-x86-64.so.2'].map(s=>resolve(libc,s)));
    await wait('Linux 共有ライブラリ');
    assert.equal(await get('files').locator('strong').count(),0);
    assert.equal(await get('arguments').locator('textarea').count(),0);
    const bad=await readFile(ctype);
    bad[bad.length-1]^=1;
    await get('ctype').setInputFiles({name:'LC_CTYPE',mimeType:'application/octet-stream',buffer:bad});
    await wait('一致しません');
    await get('ctype').setInputFiles(ctype);
    await wait('文字分類に C.utf8');
    await get('file-input').setInputFiles({name:'日誌 1.txt',mimeType:'text/plain',buffer:Buffer.from('月　火🍊\n')});
    await get('pass-0').waitFor();
    await click('add-arg');
    await get('arg-0').fill('-m');
    await click('pass-0');
    assert.equal(await get('arg-1').inputValue(),'/input/日誌 1.txt');
    await click('compare');
    await wait('12 回の出力が一致');
    assert.equal(await get('output').textContent(),'5 /input/日誌 1.txt\n');
    result.wc=await metrics();
    await capture('count');
    await get('arg-0').fill('-w');
    assert.equal(await get('run').innerText(),'実行');
    assert.equal(await metrics(),'');
    await click('run');
    await checkOutput('2 /input/日誌 1.txt\n');
    await click('locale');
    await wait('標準の C');
    await click('run');
    // GNU wc in the C locale sees no printable characters on this line.
    await checkOutput('0 /input/日誌 1.txt\n');
    await get('input').fill('A　B\n');
    await click('unset-1');
    await click('run');
    await checkOutput('1\n');
    await click('pass-0');
    await click('unset-0');
    assert.equal(await get('arg-0').inputValue(),'/input/日誌 1.txt');
    await page.keyboard.press('Escape');
    await page.locator('#foreign-window').waitFor({state:'hidden'});
    await page.locator('#native-file').click();
    assert.equal(await get('files').locator('strong').count(),0);
    assert.equal(await get('arguments').locator('textarea').count(),0);
    assert.ok(await get('options').isHidden());
    result.steps.push('GNU wc with a Japanese filename, verified C.utf8, edited arguments and cleared the session');
  }
  if (hostedPE) {
    await selection('cpp-sort.exe',await readFile(resolve(hostedPE,'cpp-sort.exe')));
    await wait('Win64 コンソール');
    const caption=get('window').locator('summary');
    await caption.filter({hasText:'呼び出すと停止'}).waitFor();
    assert.equal(await get('output').textContent(),'');
    const imports=get('window').locator('dl dt').filter({hasText:'未対応'});
    assert.ok(await imports.count()>0);
    assert.ok((await caption.textContent()).includes(' '+await imports.count()+' 件'));
    await caption.click();
    assert.match(await get('window').locator('dl').innerText(),/kernel32\.dll!VirtualProtect/);
    await capture('hosted-unavailable');
    await caption.click();
    await get('input').fill('みかん\nApple\nりんご\nみかん\n');
    await click('run');
    await checkOutput('Apple\nみかん\nりんご\n');
    assert.ok((await caption.textContent()).includes('呼び出すと停止'));
    await capture('hosted-sort');
    result.steps.push('hosted C++ sort and explicit unsupported import list');
  }
  await selection('notes.kex',signed);
  await wait('開発署名と内容が一致');
  assert.equal(await get('window').locator('summary').textContent(),'ファイルと照合結果');
  assert.ok(await get('run').isHidden());
  result.steps.push('read-only KEX validation');
  await capture('kex');
  const bad=Buffer.from(signed);
  bad[bad.length-1]^=1;
  await selection('modified.kex',bad);
  await wait('照合できません');
  assert.ok(await get('run').isHidden());
  await selection('truncated.exe',exe.subarray(0,15));
  await wait('ヘッダー');
  assert.ok(await get('run').isHidden());
  const other=Buffer.from(elf);
  other.writeUInt16LE(62,18);
  await selection('x64',other);
  await wait('リトルエンディアン');
  assert.ok(await get('run').isHidden());
  result.steps.push('refused altered signing, truncated input and unsupported ISA');
  if (filters) {
    await page.keyboard.press('F2');
    assert.equal(await page.locator('#tools').evaluate(n=>n.open),false);
    await page.keyboard.press('Escape');
    await page.locator('#foreign-window').waitFor({state:'hidden'});
    assert.equal(new URL(page.url()).hash,'#native');
    await page.goto(url+'#notes');
    const note=page.locator('#note'), open=page.locator('#open-filter'), undo=page.locator('#undo-output');
    const text='朝 🌏\nreview C++\n夕方の予定', start=text.indexOf('review'), end=text.indexOf('\n夕');
    await note.fill(text);
    const select=async(a,b)=>note.evaluate((n,[from,to])=>{
      n.focus();
      n.setSelectionRange(from,to);
    },[a,b]);
    const run=async (name,label,input)=>{
      await open.click();
      assert.equal(await get('input').inputValue(),input);
      await selection(name,await readFile(resolve(filters,name)));
      await wait(label);
      await click('run');
      await checkOutput(input.replace(/[a-z]/g,c=>c.toUpperCase()));
      await get('edit').waitFor();
    };
    await select(start,end);
    await run('x86_64.exe','Win64 コンソール','review C++');
    await capture('filter');
    await click('replace');
    assert.equal(await note.inputValue(),text.replace('review','REVIEW'));
    await capture('applied');
    await undo.click();
    assert.equal(await note.inputValue(),text);
    assert.deepEqual(await note.evaluate(n=>[n.selectionStart,n.selectionEnd]),[start,end]);
    assert.ok(await undo.isHidden());
    await select(0,0);
    await run('aarch64.elf','Linux 静的リンク',text);
    assert.ok(await get('replace').isHidden());
    await click('append');
    assert.equal(await note.inputValue(),text+'\n'+text.replace('review','REVIEW'));
    await undo.click();
    result.steps.push('Win64 on selection and Arm64 on full note, apply once and undo');
    await select(start,end);
    await run('i686.exe','Win32 コンソール','review C++');
    await note.evaluate(n=>{
      n.value='新しい編集';
      n.dispatchEvent(new Event('input',{bubbles:true}));
    });
    await click('replace');
    await wait('元のメモが変わりました');
    assert.equal(await note.inputValue(),'新しい編集');
    await page.keyboard.press('Escape');
    await note.fill('字'.repeat(2048));
    await select(0,1);
    await run('x86_64.elf','Linux 静的リンク','字');
    await click('append');
    await wait('6,144 バイトを超えます');
    assert.equal(await note.inputValue(),'字'.repeat(2048));
    await page.setViewportSize({width:390,height:844});
    await capture('filter-small');
    assert.ok(await page.locator('#foreign-window').evaluate(n=>n.scrollWidth<=n.clientWidth+1));
    await page.keyboard.press('Escape');
    await capture('note-small');
    assert.ok(await open.evaluate(n=>n.getBoundingClientRect().right<=innerWidth));
    assert.equal(new URL(page.url()).hash,'#notes');
    await page.keyboard.press('Escape');
    await page.waitForURL('**/#dawn');
    result.steps.push('preserved newer edit and full UTF-8 byte budget, narrow layout and modal Escape');
  }
  assert.equal(result.outside,0);
  assert.deepEqual(result.errors,[]);
  result.completed=true;
} catch (error) {
  console.error(result.steps.at(-1),await get('status').textContent({timeout:500}).catch(()=>''),
    (await get('output').textContent({timeout:500}).catch(()=>'')).slice(0,280),result.errors);
  await capture('failure').catch(()=>{});
  throw error;
} finally {
  clearTimeout(deadline);
  await browser.close();
  console.log(JSON.stringify(result,null,2));
}
