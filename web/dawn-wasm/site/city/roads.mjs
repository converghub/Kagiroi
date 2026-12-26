import { el, node, title, label, action, para, row, reading, detail, ms, downloadLetter } from './shell.mjs';
import { evidence } from './quest.mjs';
import { urlLimit } from './letters-wire.mjs';
import { plans } from './painter.mjs';
import { availableHere } from './visitors.mjs';
import { updateState } from './updater.mjs';

const kinds = {offer:'提案', receipt:'再現報告', withdraw:'撤回'};

function address(token) {
  const url=new URL('../index.html',import.meta.url);
  url.hash='city/'+token;
  return url.href;
}

function textBox(id,name,value,locked=false) {
  const field=node('textarea');
  field.id='city-'+id;
  field.value=value;
  field.readOnly=locked;
  field.rows=2;
  field.maxLength=urlLimit;
  field.spellcheck=false;
  field.setAttribute('aria-label',name);
  field.placeholder=name;
  return field;
}

function provenance(event,build) {
  return detail('署名した街と試験条件',
    reading('署名した街',event.name),node('code',event.id),
    reading('便り',kinds[event.kind]+' ・ '+event.seq),
    reading('対応する配布世代',build.slice(0,12)),node('code',build),
    ...(event.origin?[para('別の街から育てた更新器です。次は送り主が署名した履歴で、この街ではまだ検証していません。'),
      node('small','元の便り'),node('code',event.origin.letter),
      node('small','親の更新器'),node('code',event.origin.parent),
      node('small','後継の更新器'),node('code',event.origin.child)]:[]),
    para('変更は「'+plans[0]+'」から「'+plans[event.plan]+'」へ。2つの DisplayOS で同じ22操作を6周し、全画素を照合します。描画時間は操作ごとの平均の中央値です。撤回すると最初の描画方法に戻ります。'),
    reading('便りの SHA-256',''),node('code',event.digest));
}

function showReturn(box,event) {
  const {generation,previous,generate,deliver}=event.report;
  const timings=pair=>pair.map(t=>ms(t/1000)).join(' → ');
  box.append(detail('往復報告 ・ '+event.name+' の第'+previous+'世代から第'+generation+'世代へ',
    para('元の街が4つの未見課題で比較した結果です。2つの街の署名と設定を照合しました。通信先や位置情報は含みません。'),
    reading('後継の生成 ・ 旧版を先に',timings(generate[0])),
    reading('後継の生成 ・ 新版を先に',timings(generate[1])),
    reading('配布のみ ・ 旧版を先に',timings(deliver[0])),
    reading('配布のみ ・ 新版を先に',timings(deliver[1])),
    ...(generate.every(([before,after])=>after<before)?[]:[para('後継の生成が両方の順序で短縮したとは確認できていません。')]),
    para('いずれも旧版 → 新版の順で表示します。時刻は報告者の計測で、相手の端末や地域は確認していません。'),
    node('small','報告の SHA-256'),node('code',event.digest)));
}

const features={proposal:'提案',extension:'派生',result:'往復結果',withdraw:'撤回'};
function featureInfo(event) {
  const count=bits=>BigInt('0x'+bits).toString(2).replaceAll('0','').length;
  const report=event.reports.at(-1);
  const cases=report ? ' ・ '+count(report.after)+' / 255通り' : '';
  return detail(event.name+' の'+features[event.kind]+cases,
    node('code',event.program),
    ...event.reports.map(t=>reading('欠損 '+t.missing.toString(2).padStart(8,'0'),
      count(t.before)+' → '+count(t.after)+' 通り')),
    ...(report?[para('1の位置が欠損した断片です。旧版での失敗、破損時の自動復帰と再試行を照合しました。')]:[]),
    node('small','街の識別値'),node('code',event.id),
    node('small','ファイルの署名対象の SHA-256'),node('code',event.digest));
}

function showFeatures(box,model,canWrite) {
  const area=node('section');
  area.id='city-features';
  box.append(node('hr'),area);
  area.append(node('h3','更新ファイルの欠損を直す'));
  const state=model.atlas.feature;
  if (state?.error) {
    area.append(para('復元手順の履歴を照合できません。共有と採用を止めました。'));
    return;
  }
  const {own,peer,retired,outgoing,canAdvance}=state ?? {canAdvance:true};
  const draft=model.featureDraft?.event;
  area.append(para('8分割したファイルを復元する新機能です。署名した提案を別の街で育て、元の街に返せます。描画や速度の設定は変わりません。'));
  if (own) area.append(reading('この街の復元手順','第'+own.step+'世代'),featureInfo(own));
  if (retired) area.append(para('相手が撤回しました。手元の復元手順は残し、派生と共有を止めました。'));
  else if (peer) area.append(featureInfo(peer));
  if (draft) {
    area.append(para('署名と復元手順を照合しました。まだこの街の履歴には入っていません。'),featureInfo(draft));
    if (draft.kind==='withdraw' || draft.kind==='result')
      area.append(action('feature-record',draft.kind==='withdraw'?'撤回を記録する':'往復結果を記録する',true,!canWrite));
    else if (draft.step<8)
      area.append(action('feature-advance','独自に試し、次世代を採用して署名',true,!canWrite));
    else area.append(action('feature-record','最終結果を記録する',true,!canWrite));
    area.append(action('feature-dismiss','見送る'));
  } else {
    const input=node('input');
    input.type='file';
    input.accept='.kagiroi,text/plain';
    input.id='city-feature-file';
    input.hidden=true;
    area.append(input,action('feature-load','復元の便りを開く',false,!canWrite));
    if (canAdvance) area.append(action('feature-advance',own?
      '結果を引き継ぎ、次世代を採用して署名':'復元を試し、最初の手順を採用して署名',true,!canWrite));
    if (outgoing) area.append(action('feature-save',own?
      '欠損を復元して'+features[own.kind]+'を保存':'撤回の便りを保存',false,!canWrite));
    if (own) area.append(action('feature-withdraw','手順を外し、撤回に署名',false,!canWrite));
  }
  area.append(para('ファイルには仮名の公開鍵、対応版、親の識別値、復元手順と試験記録を含めます。端末や地域は確認できません。自動送信はしません。'));
}

export function showRoads(model,canWrite) {
  const box=el('roads');
  const { atlas, visiting, incoming, build }=model;
  box.replaceChildren(label('ROUTES / 街をつなぐ'),title(visiting?visiting.name+' を訪問中':'ほかの街へ、便りを。'));
  if (!atlas) {
    box.append(para('署名した便りの交換には、このブラウザへの鍵の保存が必要です。通常起動の編集タブでお試しください。'));
    return;
  }
  const {active,visits,history,peers,outgoing}=atlas;
  if (model.past) {
    const {card,test}=model.past;
    box.replaceChildren(label('ARCHIVE / 別の配布版'),title(card.name+' の記録'),
      para('署名を確認しました。今も有効な提案かどうかは分かりません。訪問や採用、再配布には使えません。'),
      reading('記録された方法',plans[card.plan]),
      reading('当時の測定 ・ '+card.samples+'操作',ms(card.before)+' → '+ms(card.after)),
      ...(card.faster===false?[para('両方の順序での短縮は確認できていません。')]:[]),
      detail('署名された出所',node('small','便りの番号　'+card.seq),
        node('small','相手が記載した配布世代'),node('code',card.build),
        node('small','便りの SHA-256'),node('code',card.digest)),
      node('hr'),node('h3','今の版で確かめる'),
      para('同じ番号の描画方法を、今の DisplayOS の複製で試します。別の版のコードや設定は読み込みません。'));
    if (test) box.append(
      reading('今の端末 ・ '+test.samples+'操作',ms(test.before.median)+' → '+ms(test.after.median)),
      para('全画素と集計値が一致しました。'+(test.faster?'両順で短縮しました。':'両順での短縮は確認できませんでした。')+
        'この試験では設定を変えません。'));
    box.append(action('past-compare',test?'もう一度試す':'採用せずに比べる',true,!canWrite),
      action('past-close','記録を閉じる'));
    return;
  }
  if (visiting) {
    const e=visiting, peer=peers.find(p=>p.id===e.id);
    box.append(para('届いた街の保存記録です。地図には公開された描画の操作数だけを映しています。'),
      reading(kinds[e.kind],plans[e.plan]),...evidence(e.trial),provenance(e,build));
    if (peer) box.append(node('h3','光の道 ・ '+atlas.name),...evidence(peer.local));
    if (e.kind==='offer') {
      if (e.origin) {
        const trace=node('section');
        trace.id='city-lineage';
        trace.append(node('h3','更新器の出所を確かめる'));
        if (model.lineage) {
          const {name,parentWidth,childWidth}=model.lineage;
          trace.append(reading('元の便り',name),
            reading('同時に扱う件数',parentWidth+' 件 → '+childWidth+' 件'),
            para('2通の署名を確認しました。手元で生成した親と後継のハッシュは便りの記録と一致します。現在の有効性や速度は別に確かめてください。'));
        } else {
          trace.append(para('元の街から受け取った便りで、親と後継のコードを照合します。訪問の記録や更新器の実行は行いません。'),
            textBox('ancestor','元の街のリンクか便りを貼り付ける',''),
            action('check-lineage','2通の便りを照合する',false,!canWrite));
        }
        box.append(trace);
      }
      if (!active && !model.armed)
        box.append(action('test-letter','自分の街で試す',true,!canWrite));
      else if (!peer) box.append(para('別の方法を試す前に、課題で現在の採用か切替試験を解除してください。'));
      if (e.retired) box.append(para('元の便りが終了したため、この更新設定は採用できません。'));
      else if (e.hint) box.append(action('use-hint','この街の更新方法も検討する',false,!canWrite));
      if (!atlas.retired && active?.hint && e.origin?.letter===active.digest) {
        const {comparison,from,hint}=updateState();
        const ready=hint && from?.digest===e.digest && comparison?.source==='peer';
        const receipt=atlas.returns.find(r=>r.report.branch===e.digest);
        box.append(node('h3','この街から育った提案です'));
        if (receipt) showReturn(box,receipt);
        if (ready && (!receipt || receipt.report.result===comparison.hash)) {
          box.append(para('世代、公開モジュール4件の識別値と計測結果を署名します。保存後、ファイルを相手に渡せます。'),
            action('save-return',receipt?'同じ往復報告を保存':'往復報告に署名して保存',true,!canWrite));
        } else if (!receipt) {
          box.append(para('この街の元の提案を残したまま、上の「更新方法も検討する」から比較してください。届いた設定を採用し、初めての4課題を解き終えたら、ここで報告を保存できます。測った時間は、短縮しなかったときもそのまま載せます。'));
        }
      }
    }
    box.append(action('home','自分の街に戻る'));
    return;
  }
  box.append(reading('この街',atlas.name),reading('光の道',peers.length+' 本'));
  if (atlas.legacy) box.append(para('旧版の鍵と受信履歴は保管しています。便りを送受信する際に、新しいIDを作るか確認します。'));
  for (const event of atlas.returns) showReturn(box,event);
  if (atlas.retired) {
    box.append(para('元の便りが終了したため、派生した便りの共有を止めました。採用済みの描画はこの街で引き続き使えます。'),
      action('withdraw','描画を戻して、撤回の便りを作る',false,!canWrite));
  } else if (outgoing) {
    const kind=active?.kind ?? 'withdraw';
    box.append(node('h3',kinds[kind]+'を渡す'),
      para(kind==='receipt'?'元の街へ報告を返すと、両方の街に道が光ります。':kind==='withdraw'?
        '前の便りを渡した相手に撤回を届けてください。先方が受け取ると光の道が消えます。':
        '別の端末やブラウザに渡して、同じ方法が効くか試してもらいましょう。'),
      textBox('outgoing','渡す便り',address(outgoing),true),
      row(action('copy','リンクをコピー',true),action('save-letter','ファイルに保存')));
    if (active) {
      if (active.hint) box.append(para('再試験を通った更新器の転送設定も含みます。'));
      box.append(provenance(active,build),action('withdraw','この街で撤回',false,!canWrite));
    }
  } else box.append(para('課題を解いて採用すると、別の街に描画方法を渡せます。'),
    action('to-quest','課題へ'));
  showFeatures(box,model,canWrite);
  if (availableHere()) {
    box.append(node('hr'),node('h3','公開中の街を訪ねる'),
      para('開発用の同じ端末で、別々に育てた2つの街です。端末内の言語モデルが選んだ描画案と、評価済みの更新設定を訪問できます。'));
    if (!model.publicVisits) box.append(action('destinations','2つの街の署名を確認する',false,!canWrite));
    else for (const [i,card] of model.publicVisits.entries()) {
      const known=visits.some(item=>item.id===card.id);
      box.append(action(known?'peer-'+card.id:'destination-'+i,
        card.name+'　'+plans[card.plan],false,!known&&!canWrite));
    }
  }
  box.append(node('hr'),node('h3','便りを受け取る'),
    textBox('incoming','届いたリンクか便りを貼り付ける',incoming),
    row(action('visit','署名を確認して訪問',true,!canWrite),action('load-letter','ファイルを選ぶ',false,!canWrite)),
    action('past-read','別の版の記録を読む',false,!canWrite));
  const file=node('input');
  file.type='file';
  file.id='city-letter';
  file.accept='.kagiroi,text/plain';
  file.hidden=true;
  box.append(file);
  if (visits.length) box.append(node('h3','訪問した街'));
  for (const e of visits) {
    const lit=peers.some(p=>p.id===e.id);
    const btn=action('peer-'+e.id,(lit?'✦ ':'')+e.name+'　'+kinds[e.kind]);
    btn.classList.toggle('city-road',lit);
    box.append(btn);
  }
  if (history.length) box.append(detail('以前の便り　'+history.length+'通',
    ...history.map(e=>reading(e.name+' ・ '+(e.reason==='withdrawn'?'撤回':'更新'),ms(e.trial.before)+' → '+ms(e.trial.after)))));
  box.append(para('共有するのは仮名の公開鍵、提案者の種別、対応版、設定と計測記録です。別の街の案を育てた場合は元の便りと親子の識別値も含みます。メモ、会話、ファイル内容は送りません。署名から実名や相手の測定環境は確認できません。'));
}

export async function sendLetter(model,save) {
  const token=model.atlas?.outgoing;
  if (!token) throw Error('渡せる便りがありません。');
  if (!save) {
    try { await navigator.clipboard.writeText(address(token)); }
    catch {
      el('outgoing')?.select();
      return '選択したリンクをコピーしてください。';
    }
    return 'リンクをコピーしました。';
  }
  downloadLetter(token,model.atlas.name);
  return '便りを書き出しました。';
}
