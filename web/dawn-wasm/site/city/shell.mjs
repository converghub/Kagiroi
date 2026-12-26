import { markup } from '../marks.mjs';
// Only literal page structure. Every observation and resident utterance is text.
export function layout(root) {
  root.innerHTML = '<div id="city-map"><canvas id="city-flight" tabindex="0" aria-label="折り鶴で街を飛ぶ。ドラッグで旋回、矢印で街区を選択、スペースで自動飛行"></canvas>' +
  '<div id="city-bar"><div class="city-title"><h1>記憶を編む街</h1><span id="city-name"></span></div>' +
  '<div id="city-map-top"><span class="city-group" role="group" aria-label="飛び方"><button data-do="sky" title="街全体を見渡す（0）。もう一度押すと、外側の都市まで引きます">全景</button>' +
  '<button data-do="tour" id="city-tour" aria-pressed="false" aria-keyshortcuts="T" title="自動で飛んで巡る（T）">飛んで巡る</button></span>' +
  '<button id="city-history" type="button" aria-expanded="false" aria-controls="city-history-panel" aria-keyshortcuts="R" title="OS がいつ止まり、何秒で戻ったかを見る（R）">'+markup('clock')+'<span id="city-history-label">復旧履歴</span></button>' +
  '<button id="city-wide" type="button" aria-pressed="false" aria-keyshortcuts="H" title="街を画面いっぱいに広げる（H）">'+markup('full')+'全画面</button></div>' +
  '<button id="city-menu" type="button" aria-expanded="false" aria-controls="city-side" title="課題・進化・住人・往来・道具">'+markup('menu')+'街のメニュー</button>' +
  '<a href="#dawn" id="city-back" title="デスクトップに戻る（F4）" aria-keyshortcuts="F4">'+markup('desktop')+'Dawn に戻る</a></div>' +
  '<nav id="city-worlds" class="city-group" aria-label="飛行先"><button data-scene="nexus">電脳中枢</button><button data-scene="corridor">記憶の回廊</button><button data-scene="ink">墨の織路</button></nav>' +
  '<span id="city-keys">ドラッグで見回す　WASD で飛ぶ　Shift で加速　街区を押して降りる</span>' +
  '<div id="city-zoom" class="city-group" role="group" aria-label="拡大と縮小"><button value="out" aria-label="縮小">−</button><button value="in" aria-label="拡大">＋</button></div>' +
  '<section id="city-history-panel" hidden aria-label="OS の復旧履歴を閲覧">' +
  '<div class="city-history-head"><span id="city-history-icon"></span>' +
  '<div class="city-history-words"><strong id="city-history-title" role="status"></strong><span id="city-history-meta"></span></div>' +
  '<div class="city-history-actions"><button type="button" id="city-history-replay" disabled title="復旧の演出をもう一度見る（Enter）">もう一度</button>' +
  '<button type="button" id="city-history-sample">見本で見る</button>' +
  '<button type="button" id="city-history-theater" aria-haspopup="dialog" disabled>'+markup('play')+'立体再生</button>' +
  '<button type="button" id="city-history-import">'+markup('open')+'ファイルを開く</button><input id="city-history-file" type="file" hidden accept=".json,application/json"></div></div>' +
  '<ol id="city-history-steps"><li>'+markup('clock')+'<b>書き出す</b><span>復旧履歴の画面で「履歴を書き出す」</span></li>' +
  '<li>'+markup('open')+'<b>ここで開く</b><span>kagiroi-history.json を選ぶ</span></li>' +
  '<li>'+markup('city')+'<b>街でたどる</b><span>止まった所と、戻るまでの時間が見える</span></li></ol>' +
  '<div id="city-history-notice" role="status"></div>' +
  '<div id="city-history-deck" hidden><div class="city-history-line">' +
  '<button type="button" id="city-history-prev" aria-label="前の保存時点" aria-keyshortcuts="ArrowLeft">←</button>' +
  '<div class="city-history-track"><ol id="city-history-stops" aria-hidden="true"></ol>' +
  '<input type="range" id="city-history-time" min="0" max="0" step="1" aria-label="保存時点をたどる"></div>' +
  '<button type="button" id="city-history-next" aria-label="次の保存時点" aria-keyshortcuts="ArrowRight">→</button></div>' +
  '<div class="city-history-part"><h3>復旧と、かかった時間</h3><div id="city-history-event" role="group" aria-label="この時点の復旧と所要時間"></div></div>' +
  '<div class="city-history-part"><h3>動いていたもの<small>棒は使った CPU 時間</small></h3><div id="city-history-process" role="group" aria-label="この時点で動いていたもの"></div>' +
  '<span id="city-history-summary" role="status"></span></div></div></section>' +
  '<span id="city-boarding" role="status" hidden></span></div>' +
  '<div id="city-side"><nav aria-label="街でできること" id="city-tabs"></nav>' +
  '<div id="city-map-bottom"><label class="city-pick"><small>観測点</small><select id="city-place" aria-label="街区へ飛ぶ"></select></label>' +
  '<div class="city-spacer"><span id="city-role"></span><small id="city-activity"></small></div>' +
  '<button data-do="record" id="city-source">記録を開く</button><button type="button" id="city-side-close" class="window-close" aria-label="街のメニューを閉じる" title="閉じる（Esc）">閉じる</button><input type="file" accept=".klog,.ink,application/octet-stream" id="city-file" hidden></div>' +
  '<div id="city-panels">' +
  '<div class="city-page" id="city-quest"><div id="city-challenge"></div>' +
  '<div id="city-exhibit" hidden><div><canvas width="1024" height="576"></canvas><small>現行</small></div>' +
  '<div><canvas width="1024" height="576"></canvas><small>候補</small></div></div><div id="city-result"></div></div>' +
  '<div class="city-page" id="city-evolve" hidden></div><div class="city-page" id="city-people" hidden></div>' +
  '<div class="city-page" id="city-roads" hidden></div><div class="city-page" id="city-tools" hidden><small class="city-number">DAWN / TOOLSMITH</small><h2>道具をつくる</h2><div id="city-workshop"></div><h3>待ち時間を見えるように</h3><p>希望を一言で。端末で小さなプログラムを作り、試験を通してから Dawn に置きます。</p><div id="city-panel-host"></div></div></div>' +
  '<p id="city-status" role="status" hidden></p><div id="city-foot"><button type="button" id="city-morning" data-do="morning" aria-label="朝の開発報告" disabled>朝報</button><span id="city-mode"></span><span id="city-collaborators"></span><button data-do="help">遊び方</button></div></div>' +
  '<dialog id="city-guide" class="dawn-window" aria-labelledby="city-guide-title"><div class="window-title"><h2 id="city-guide-title">街の遊び方</h2>' +
  '<form method="dialog"><button class="window-close">閉じる</button></form></div>' +
  '<h3>飛ぶ</h3><dl><dt>ドラッグ</dt><dd>見回す。ピンチやホイールで近づきます。</dd><dt>クリック</dt><dd>街区名を押すと、その街区に降ります。</dd>' +
  '<dt>W A S D / Q E</dt><dd>前後左右と高さ。先に街を一度押してください。</dd><dt>↑ ↓</dt><dd>近づく・離れる。</dd><dt>1 2 3</dt><dd>電脳中枢・記憶の回廊・墨の織路へ。</dd>' +
  '<dt>T / 0</dt><dd>自動で巡る・全景に戻る。</dd><dt>H / F4</dt><dd>全画面・デスクトップとの行き来。</dd><dt>Esc</dt><dd>開いているものを一つ閉じます。</dd></dl>' +
  '<p>街区名の横の数字は、このタブで観測した処理の回数です。球から伸びる光は通信の演出です。画面の動きを減らす設定では「飛んで巡る」で次の観測点へ進みます。</p>' +
  '<h3>最初の仕事</h3><p>「街のメニュー」の「課題」でメモの遅延を測り、「住人」で仲間を招きましょう。住人と選んだ描画方法を別々の DisplayOS で動かして、画素と速さを確かめます。採用すると、このタブのメモにすぐ効きます。</p>' +
  '<h3>次の改善をつくる</h3><p>「進化」では更新器が自分の後継を作ります。承認後にその場で切り替えるか再起動し、初めての課題でも試します。「道具」で待ち時間のパネルを作ると、次の更新でも内訳が分かります。</p>' +
  '<h3>ほかの街を訪ねる</h3><p>「往来」から便りを交換します。受け取った街が独立に試し、結果を見て採用したときに道が光ります。自分の街へ報告を返してもらうとこちらにも届きます。</p>' +
  '<h3>復旧履歴を読む</h3><p>「復旧履歴」（R）では、OS がいつ止まり、何秒で戻ったかを時間の線でたどれます。はじめは「見本で見る」をどうぞ。自分の記録は、復旧履歴の画面から書き出した JSON を開きます。左右キーで保存時点を移り、塔か棒を押すとその処理を選べます。塔は最大10組で、残りは点です。中央の光の輪は監督者の記録です。光と動きは演出で、実機への操作は行いません。</p>' +
  '<p>このブラウザに残る記録です。別の端末には自動同期しません。描画と待ち時間は開発用の計測で、実機の表示時刻や全OSの速度の保証には使いません。</p></dialog>';
}

export const tabs=[
  ['quest','課題','M3 17h3l3-11 4 14 3-9 2 6h3'],
  ['evolve','進化','M20 12a8 8 0 1 1-2-5M20 3v5h-5M8 12h8M12 8v8'],
  ['people','住人','M15 8a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0ZM5 20c0-8 13-8 13 0M18 5q5 3 0 6m1 3q3 2 3 5'],
  ['roads','往来','M2 9h18l-4-4m6 10H4l4 4'],
  ['tools','道具','M4 21v-8m8 8V9m8 12v-5M4 9V3m8 2V3m8 9V3M2 9h4m4-4h4m4 7h4']
];
export const el = id => document.getElementById('city-'+id);
export function node(tag,text,cls) {
  const n=document.createElement(tag);
  if (text!==undefined) n.textContent=text;
  if (cls) n.className=cls;
  return n;
}
export const para = text => node('p',text);
export const label = text => node('small',text,'city-number');
export const title = text => node('h2',text);
export const ms = n => !Number.isFinite(n) ? '—' : (n>0 && n<.01 ? '<0.01' : n.toFixed(n>=10?1:2))+' ms';
export function action(name, text, primary=false, disabled=false) {
  const btn=node('button',text,primary?'city-primary':'city-button');
  btn.type='button';
  btn.dataset.do=name;
  btn.disabled=disabled;
  return btn;
}
export function row(...items) {
  const wrap=node('div',undefined,'city-row');
  wrap.append(...items);
  return wrap;
}
export function detail(caption,...children) {
  const section=node('details');
  section.append(node('summary',caption),...children);
  return section;
}
export function reading(name,value) {
  const line=node('div',undefined,'city-reading');
  line.append(node('span',name),node('strong',value));
  return line;
}
export function comparison(before,after,left='現行',right='候補') {
  const view=node('div',undefined,'city-comparison');
  const cell = (name,value) => {
    const b=node('div');
    b.append(node('small',name),node('strong',ms(value)));
    return b;
  };
  view.append(cell(left,before),node('span','→'),cell(right,after));
  return view;
}

export function downloadLetter(token,name) {
  const a=node('a');
  const url=URL.createObjectURL(new Blob([token],{type:'text/plain'}));
  a.href=url;
  a.download=name+'.kagiroi';
  a.click();
  setTimeout(()=>URL.revokeObjectURL(url),1000);
}
