import { el, node, title, para, action, label, comparison, row, detail, reading, ms } from './shell.mjs';
import { plans } from './painter.mjs';
import { districts } from './ink.mjs';
import { highlights } from './evolution-view.mjs';
import { showTicket } from './consultation.mjs';

const mb = bytes => (bytes/1048576).toFixed(1)+' MiB';
export const credit = { owner:'所有者', resident:'端末の探索役', 'local-model':'端末内の言語モデル', guest:'持ち込み案・本人未確認' };

export function evidence(trial) {
  return [comparison(trial.before,trial.after),reading('提案',credit[trial.author]),
    reading('検証','DisplayOS の独立した複製'),reading('全画素一致',trial.samples+'操作'),
    ...(trial.faster===false?[para('両方の順序での短縮は確認できていません。')]:[])];
}

function reportSource(model) {
  const out=el('challenge'), t=model.recorded, selected=model.selected;
  out.replaceChildren(label('ARCHIVE / 保存記録'),title(selected<0?'街の記録':districts[selected].name),
    reading('全イベント',t.total.toLocaleString('ja-JP')+' 件'), reading('欠落・エラーの印',String(t.losses)),
    para('この端末で開いた過去の記録です。現在の街には適用されません。'));
  const current=t.events.filter(e=>selected<0 || e.actor===selected || e.peer===selected);
  const frames=current.filter(e=>Number.isFinite(e.frameUs));
  if (frames.length) {
    const longest = frames.reduce((a,b)=>Math.max(a,b.frameUs),0);
    out.append(reading('描画処理の最長',ms(longest/1000)),para('サービス進入から表示処理が返るまでの時間です。'));
  }
  const rows = current.slice(-12).reverse().map(e=>reading(districts[e.actor].name,
    '0x'+e.code.toString(16)+(e.peer>=0?' → '+districts[e.peer].name:'')));
  out.append(detail('直近のイベント',...rows),action('current','今の街に戻る',true));
}

export function showQuest(model,canWrite) {
  const out=el('challenge'), result=el('result');
  const {survey,proposal,comparison:test,atlas,selected,origin,armed}=model;
  const live=atlas?.active;
  result.replaceChildren();
  el('exhibit').hidden=!(survey || test) || !!model.recorded || !!model.ticket;
  if (model.recorded) return reportSource(model);
  if (model.ticket) return showTicket(model,canWrite);
  if (live || armed) {
    out.replaceChildren(label(armed?'NEXT INPUT / 切替待ち':'DISPLAYOS / 採用中'),
      title(armed?'書きながら、切り替える':live.trial.faster===false?'描画方法を替えました':'渋滞がほどけました'),
      para(plans[armed?test.plan:live.plan]));
    if (live) out.append(...evidence(live.trial));
    out.append(para(armed?'メモで日本語を変換してください。最初の未確定入力で切り替え、次の入力で1画素だけ違う候補を試します。':
      'Dawn のメモに反映しました。実測はこの端末の値です。別の街で再現したら、ここから道が伸びます。'),
      row(action('note','メモで試す',true),action(armed?'cancel':'withdraw',armed?'試験を中止':'撤回する',false,!canWrite)));
    if (live) result.append(action('to-roads','ほかの街へ届ける'),action('to-evolve','次の更新器を育てる'));
    if (model.hot) result.append(para(model.hot));
    return;
  }
  out.replaceChildren(label('QUEST 01 / DISPLAYOS'),title('街の渋滞を直す'));
  if (selected>=0 && selected!==2) {
    out.append(reading(districts[selected].name,districts[selected].role));
  }
  if (!canWrite) out.append(para('通常起動の編集タブで試験と採用ができます。'));
  if (origin) out.append(para(origin.name+' から受け取った手順を、この街の DisplayOS で独立に試します。'));
  if (!survey && !origin) {
    out.append(para('文字を打つたびに、画面全体を描き直しているようです。折り鶴で DisplayOS へ調べに行きましょう。'),
      action('survey','メモの描画を測る',true,!canWrite),
      para('試験用の日本語を入力します。あなたのメモは読みません。'));
    result.append(node('hr'),label('QUEST 02 / AUTOGENESIS'),node('h3','自分を直す更新器'),
      para('更新器が自分の後継を作ります。どの世代がいちばん速く直せるか、同じ課題で比べましょう。'),
      ...highlights(),action('to-evolve','更新器を育てる'));
    return;
  }
  if (survey) out.append(
    reading('入力から描画までの中央値',ms(survey.before)),
    reading('同じ絵を再転送',survey.unchanged+' / '+survey.samples+' 回'),
    reading('重複した画素データ',mb(survey.unchanged*survey.bytes)));
  if (!proposal) {
    out.append(para('変換中の文章はブラウザが保持します。背景の絵が変わらなかった回も、全画面を転送していました。'),
      row(action('consult','住人と相談',true,!canWrite),action('to-people','住人を招く')),
      action('ticket','自分のAIに聞く',false,!canWrite));
  } else {
    for (const message of proposal.messages) {
      const bubble=node('div',undefined,'city-bubble');
      bubble.append(node('b',message.name),para(message.text));
      out.append(bubble);
    }
    out.append(reading('修正案 '+proposal.plan,plans[proposal.plan]));
    if (!test) out.append(action('compare','2つの実装を比べる',true,!canWrite));
  }
  if (test) {
    const {before,after}=test;
    result.append(comparison(before.median,after.median),node('p','全画素と集計値が '+test.samples+' 操作で一致','city-ok'),
      detail('比較の条件と内訳',
        para('同じ22操作を6周。先に動かす側を周ごとに入れ替えます。上の値は各操作の平均を取り、22個の中央値を求めたものです。'),
        reading('全操作をまとめた中央値',ms(before.rawMedian)+' → '+ms(after.rawMedian)),
        reading('入力から描画までの合計',ms(before.total)+' → '+ms(after.total)),
        reading('描画の上位5%の境目',ms(before.p95)+' → '+ms(after.p95)),
        reading('次の画面更新までの上位5%の境目',ms(before.nextFrame)+' → '+ms(after.nextFrame)),
        reading('画素の転送量',mb(before.bytes)+' → '+mb(after.bytes)),
        para('独立した2つの DisplayOS に同じ操作を交互に与え、1024×576の全画素を比較。入力からキャンバスへの描画までを測ります。物理ディスプレイの遅延は含みません。')));
    if (!test.faster) result.append(para('両方の順序での短縮を確認できませんでした。もう一度比べるか、速さは未確認のまま採用できます。'),
      action('compare','もう一度比べる',false,!canWrite));
    if (!model.atlas?.signed)
      result.append(para('初めて採用するときに、この街の署名鍵をブラウザに保存します。署名した結果は自分で共有するまで端末内に残ります。'));
    result.append(action('adopt',test.faster?'この街で採用':'短縮は未確認のまま採用',test.faster,!canWrite),
      action('arm','日本語の変換中に切替・復帰を試す',false,!canWrite),
      para('変換中の試験では、次の未確定入力で採用し、さらに1画素の故障を注入して復帰を確かめます。'));
  }
  if (!origin) result.append(detail('自分で方法を選ぶ',
    ...plans.slice(1).map((name,index)=>action('plan-'+(index+1),name,false,!canWrite))));
  result.append(action('reset','最初から調べる'));
}
