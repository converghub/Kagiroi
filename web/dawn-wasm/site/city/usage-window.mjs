import { learnKana } from './kana.mjs';
import { dailyTrace,daySummary } from './usage-trace.mjs';
import { paperElements } from './morning-view.mjs';

const {part,group,button,band,disclosure,line}=paperElements;
const when=day=>new Date(day*86400000).toISOString().slice(0,10).replaceAll('-','.');
const ms=t=>(t/10).toFixed(1)+' ms';
const capacity=b=>(b/1048576).toFixed(2)+' MiB';
const signed=value=>(value>0?'+':'')+value+' 段';
const fields=[
  ['起動','最初のデスクトップまでの中央値','boot',ms],
  ['メモリ容量','起動時の線形メモリ合計の中央値','bytes',capacity],
  ['かな変換','Dawn の候補を描くまでの p95','kana',ms],
  ['IME 変換','変換中の入力を描くまでの p95','ime',ms],
  ['確定した候補','辞書の順から上がった段数の合計','ranks',signed]
];
function table(rows,today) {
  const data=group('daily-grid');
  const days=[today-1,today].map(day=>daySummary(rows,day));
  data.append(part('small','Web 版 Dawn'),part('b','昨日'),part('b','今日'));
  for(const [i,[title,description,key,format]] of fields.entries()) {
    data.append(group('daily-field',part('strong',title),part('small',description)));
    for(const item of days) {
      const value=item[key];
      data.append(group('daily-num',part('strong',value===null?'未計測':format(value)),
        item.counts[i] && part('small',item.counts[i]+' 件')));
    }
  }
  return data;
}
function evidence(rows) {
  const details=disclosure('計測の条件と元の数値',
    part('p','JST で日付を分けます。各日の直近 8 起動分、変換と候補は各起動の末尾 32 件ずつです。'),
    part('p','起動はページの時刻原点からデスクトップの初期描画までです。メモリはカーネルと OrchestratorOS の WebAssembly 線形メモリ容量です。端末全体の消費量は測っていません。'),
    part('p','変換はメモで描画を頼んでから、DisplayOS の応答を照合して反映するまでです。処理待ちを含みます。キーを押してからの実時間や、画面の走査時間は含みません。p95 は小さい順で 95% の位置を切り上げた値です。'),
    part('p','候補は同梱辞書で複数の語がある場合に集計します。正の値は確定した語が辞書の順より前に出た分、負の値は後ろに回った分です。'),
    part('p','機器、タブの負荷、キャッシュ、ビルドが日によって変わります。ローカルで変更できる記録です。'));
  for(const [day,build,id,boot,kana,ime,ranks] of rows.toReversed()) {
    const sample=disclosure(when(day)+'　'+id.slice(0,8)+(boot?'　起動 '+ms(boot[0]):'　起動の計測なし'),
      part('p','配布版 '+build),part('p','起動 ID '+id));
    if(boot)sample.append(line('カーネル',boot[1]+' B'),line('OrchestratorOS',boot[2]+' B'));
    for(const [label,raw,format] of [['かな変換',kana,ms],['IME 変換',ime,ms],['順番の変化',ranks,signed]])
      if(raw.length)sample.append(part('p',label+'　'+raw.map(format).join('、')));
    details.append(sample);
  }
  return details;
}
export function deviceUsage(writable) {
  const dialog=document.createElement('dialog');
  dialog.className='morning mr-device';
  dialog.addEventListener('close',()=>{if(!dialog.open)dialog.remove();});
  dialog.setAttribute('aria-label','この端末の朝報');
  dialog.tabIndex=-1;
  dialog.addEventListener('keydown',e=>e.stopPropagation());
  const access={store:()=>localStorage,writable};
  const learning=learnKana(access), trace=dailyTrace(access);
  function render() {
    const daily=trace.inspect(),words=learning.inspect();
    const heading=band('この端末の朝報',()=>dialog.close());
    const box=group('paper',part('small',when(daily.today)+'　JST'),
      part('p',daily.enabled?'計測をこのブラウザに 7 日分残します。':'今の起動で測った値です。計測結果は保存していません。'),
      table(daily.rows,daily.today),evidence(daily.rows));
    function choose(info,feature,title,explanation,enable,clear) {
      const status=info.enabled?'有効':'停止中';
      const options=group('links'),section=group('daily-setting',line(title,status),part('p',explanation),options);
      if(info.reason)section.append(part('p',info.reason,'daily-error'));
      if(writable() && info.available) {
        if(!info.stored)options.append(button(enable,()=>{feature.enable();render();},'accent'));
        else {
          const remove=button(clear,()=>{
            const confirm=button('消去して停止',()=>{feature.clear();render();},'accent');
            options.replaceChildren(part('span',title+'の記録を消しますか？'),button('中止',render),confirm);
            confirm.focus();
          });
          options.append(remove);
        }
      }
      box.append(section);
      return options;
    }
    choose(words,learning,'かな候補の学習','同じ読みで同じ語を 2 回以上選び、単独で最多になると先頭に出します。このブラウザに残すのは同梱辞書の候補別の回数です。選んだ語の傾向がわかります。','候補の順序を学習する','学習を止めて回数を消す');
    const options=choose(daily,trace,'日ごとの計測','有効にすると、今の起動分から上の数値と配布版・起動 ID を残します。本文や読みは記録しません。学習と計測の記録は外部に送りません。','この端末に計測を残す','計測の保存を止めて記録を消す');
    if(daily.enabled && writable()) options.prepend(button(daily.morning?'起動時の朝報を止める':'毎日最初の通常起動で朝報を読む',
      ()=>{trace.greet(!daily.morning);render();}));
    if(!writable())box.append(part('p','変更には通常起動の編集タブを使ってください。'));
    dialog.replaceChildren(heading,box);
    if(dialog.open)dialog.focus({preventScroll:true});
  }
  function open() {
    trace.flush();
    render();
    if(!dialog.isConnected)document.body.append(dialog);
    if(!dialog.open)dialog.showModal();
    dialog.focus({preventScroll:true});
    dialog.scrollTop=0;
  }
  return {
    start(build,id,ms,kernel,supervisor) {
      learning.restore();
      trace.start(build,id,ms,kernel,supervisor);
      document.getElementById('device-usage').onclick=open;
      addEventListener('pagehide',trace.flush);
      document.addEventListener('visibilitychange',()=>{if(document.hidden)trace.flush();});
      addEventListener('hashchange',()=>dialog.close());
    },
    open,learning,preview:trace.preview,committed:trace.choice,
    welcome() {
      if(trace.due() && trace.claim())open();
    }
  };
}
