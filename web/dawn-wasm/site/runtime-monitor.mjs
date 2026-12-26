// Only the loopback handoff profile calls this. No note contents, payloads,
// tokens or raw Wasm memory reach the monitor or outlive this page.
const make = (name,text) => {
  const element = document.createElement(name);
  if (text) element.textContent = text;
  return element;
};

function fault(event) {
  const part = event.part === 'kernel' ? 'カーネル' : '監督';
  const reason = {
    result_mismatch:'判定の不一致',
    state_mismatch:'実行状態の不一致',
    output_mismatch:'出力の不一致',
    execution_failed:event.operation === 'consume_reply' ? '応答処理中の例外' : '実行中の例外'
  }[event.reason];
  return part+'の'+reason;
}

export function mountRuntimeMonitor(runtime) {
  const css = make('link');
  css.rel = 'stylesheet';
  css.href = new URL('./runtime-monitor.css',import.meta.url).href;
  const panel = make('aside');
  panel.id = 'runtime-monitor';
  panel.hidden = true;
  panel.setAttribute('aria-label','作業の引き継ぎ');
  const title = make('div');
  const generation = make('span');
  title.append(make('b','作業の引き継ぎ'),generation);
  const status = make('h2');
  status.setAttribute('role','status');
  const detail = make('p');
  const values = make('dl');
  const metric = name => {
    const output = make('dd');
    values.append(make('dt',name),output);
    return output;
  };
  const edits = metric('編集の同期');
  const responses = metric('通信の応答');
  const storage = metric('メモの保存');
  const download = metric('書き出し');
  const count = metric('自動復帰');
  const history = make('ol');
  const action = make('button');
  action.id = 'runtime-switch';
  action.type = 'button';
  const local = make('small','開発用 · このタブのみ　起動 '+runtime.continuity().boot.slice(0,8));
  panel.append(title,status,detail,values,history,action,local);

  const abort = new AbortController();
  const {signal} = abort;
  let pending = false, loaded = false, frame = 0;
  const candidate = runtime.services ? '最適化版' : '同じコードの検証版';
  function draw() {
    frame = 0;
    panel.hidden = !loaded || location.hash !== '#notes';
    if (panel.hidden) return;
    const state = runtime.continuity(), work = runtime.workStatus();
    const restored = state.generation === state.lastRecovery?.generation;
    panel.dataset.mode = state.blocked ? 'blocked' : state.mirrored ? 'paired' : restored ? 'recovered' : 'normal';
    generation.textContent = '実行世代 '+state.generation;
    status.textContent = state.blocked ? '処理を停止しました' : state.mirrored ? '起動版と同期中' :
      restored ? '起動版へ自動復帰' : '起動版で作業中';
    detail.textContent = state.blocked ? '待機側を確認できません。作業メモをコピーしてください。' :
      state.mirrored ? candidate+'と起動版で、カーネルと監督の応答を照合しています。' :
      restored ? fault(state.lastRecovery)+'を検出しました。待機側の応答で作業を継続しています。' :
      'カーネルと監督を交代できます。メモとアプリは開いたままです。';
    edits.textContent = work.acknowledged+' / '+work.sent+' 件'+(work.failed ? ' ・ 失敗 '+work.failed :
      work.converting ? ' ・ 変換中' : '');
    responses.textContent = work.responses+' / '+work.requests+' 件';
    storage.textContent = work.writeUnconfirmed ? (work.writeStatus === 'waiting' ?
      '応答待ち' : '未確認 ・ 再送停止') : (work.revision ? '第 '+work.revision+' 版' : '保存前') +
      (work.dirty ? ' ・ 編集あり' : '');
    storage.classList.toggle('unconfirmed',work.writeUnconfirmed);
    download.textContent = work.downloadUnconfirmed ? '未確認 ・ 再送停止' : '待機中';
    download.classList.toggle('unconfirmed',work.downloadUnconfirmed);
    count.textContent = state.recovered+' 回';
    action.disabled = pending || state.blocked || !work.canUpdate;
    action.textContent = pending ? '確認中…' : state.mirrored ? '起動版に戻す' : candidate+'に交代';
  }
  const update = () => {
    if (!frame && !signal.aborted) frame = requestAnimationFrame(draw);
  };
  function record(text) {
    history.prepend(make('li',text));
    if (history.children.length > 3) history.lastChild.remove();
    update();
  }
  runtime.observe(({detail:event}) => {
    if (event.action === 'recover') {
      record('第 '+event.generation+' 世代　'+fault(event)+' ・ 検出後 '+event.pauseMs.toFixed(2)+' ms で復帰');
    } else if (event.action === 'block') record('待機側の照合を中止しました。');
    else update();
  },{signal});
  // A pointer click should not end an ongoing editing transaction.
  action.onmousedown = event => event.preventDefault();
  action.onclick = async () => {
    if (pending || !runtime.workStatus().canUpdate) return;
    const state = runtime.continuity();
    pending = true;
    update();
    try {
      await runtime.handoff(state.mirrored ? 'restore' : 'replace',state.generation);
    } catch { record('交代を確認できませんでした。表示中の実行世代を確認してください。'); }
    finally { pending = false; update(); }
  };
  addEventListener('hashchange',update,{signal});
  css.onload = () => { loaded = true; update(); };
  document.head.append(css);
  document.querySelector('main').append(panel);
  return {update, close() {
    abort.abort();
    cancelAnimationFrame(frame);
    panel.remove();
    css.remove();
  }};
}
