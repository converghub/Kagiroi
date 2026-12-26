import { el, node, title, para, action, label, comparison, row, detail, reading, ms } from './shell.mjs';
import { updateState, trainUpdate, compareUpdate, chooseUpdate, approveUpdate, activateUpdate, keepUpdate, rollbackUpdate, noteUpdateIntervention } from './updater.mjs';
import { guestChronicle } from './guest-chronicle.mjs';
import { selfBuild } from './self-build.mjs';

const count = m => m.solved + '/' + m.total;
const pair = (a,b) => a+' → '+b;
const generationName = n => n ? '第'+n+'世代' : '初代';
function scores(before,after) {
  return [
    comparison(before.totalMs,after.totalMs,'親の探索','後継の探索'),
    reading('正しく直せた件数',pair(count(before),count(after))),
    reading('親と異なる方法で成功',pair(before.changed,after.changed)+' 回'),
    reading('親と同じ方法で成功',pair(before.reused,after.reused)+' 回'),
    reading('更新器をコンパイル',pair(before.builds,after.builds)+' 回'),
    reading('親と同じコードを再利用',pair(before.compileHits ?? 0,after.compileHits ?? 0)+' 回'),
    reading('うち復旧の累計',pair(ms(before.recoveryMs),ms(after.recoveryMs))),
    reading('人の介入',pair(before.interventions,after.interventions)),
    reading('うちパッチ提供',pair(before.patches,after.patches))
  ];
}
export function generations(evolution,format=ms) {
  const view=node('div',undefined,'city-bars');
  const max=Math.max(...evolution.totalMs);
  for (let i=0;i<evolution.totalMs.length;i++) {
    const n=evolution.generations[i], time=evolution.totalMs[i];
    const track=node('div'),bar=node('span');
    bar.style.width=(max ? time/max*100 : 0)+'%';
    track.append(bar);
    view.append(node('small',generationName(n)),track,node('b',format(time)));
  }
  return view;
}
export function highlights() {
  const current=updateState().comparison;
  const own=current && !current.rolledBack && current.evolution;
  return [node('small',own?'この街での探索時間 ・ 未見の4課題':'自己ビルドしたOSの記録 ・ 6課題の探索と復旧',
    'city-caption'),generations(own || selfBuild)];
}

function repairs(s) {
  if (!s.repairNs) return generations(s);
  // Same ordering as private_damage in s3_updater.py. Both passes count,
  // even if a single file now takes longer than it did for the parent.
  const names=['全6課題の合計','1ビットの反転','16バイトの挿入','途中の欠落',
    '16バイトの書き換え','離れた2か所の書き換え','末尾の欠落'];
  const unit=node('div',undefined,'city-repairs');
  const select=node('select'),view=node('div'),caption=node('div');
  select.setAttribute('aria-label','修復する破損を選ぶ');
  for (const name of names) select.append(node('option',name));
  caption.setAttribute('role','status');
  unit.append(select,view,caption);
  function display() {
    const index=select.selectedIndex-1;
    const times=index<0?s.totalMs:s.repairNs.map(row=>row[index]/1e6);
    view.replaceChildren(generations({generations:s.generations,totalMs:times},v=>v.toFixed(3)+' ms'));
    const best=times.map((v,i)=>v===Math.min(...times)?generationName(i):null).filter(Boolean);
    caption.textContent=(index<0?'各世代12試行':'各世代2試行')+'の探索と復旧。最短は'+best.join('・')+'です。';
  }
  select.addEventListener('change',display);
  display();
  return unit;
}

function scannerStudy(s) {
  if (!s.native) return [];
  const {selected,runs,compileMs}=s.native;
  const labels=['全探索','下限で判定','下限 ＋ Rust','下限 ＋ Rust SIMD','下限 ＋ ARM 命令'];
  const unit=node('div',undefined,'city-scan');
  const choices=node('div');
  choices.setAttribute('role','group');
  choices.setAttribute('aria-label','比較する処理');
  const filter=node('select');
  filter.setAttribute('aria-label','実ゲストの課題を選ぶ');
  filter.append(node('option',runs.length+'回の起動の合計 ・ '+runs.length*12+'試行'));
  runs.forEach((_,i)=>filter.append(node('option',generationName(i)+'の起動 ・ 12試行')));
  const chart=node('ol'),caption=node('div');
  caption.setAttribute('role','status');
  unit.append(filter,choices,chart,caption);
  filter.addEventListener('change',()=>display(unit.dataset.metric==='scan'?1:0));
  const controls=['探索と復旧','差分の走査'].map((label,index)=>{
    const button=node('button',label);
    button.type='button';
    button.addEventListener('click',()=>display(index));
    choices.append(button);
    return button;
  });
  function display(index) {
    const source=filter.selectedIndex ? [runs[filter.selectedIndex-1]]:runs;
    const metric=index?'scanNs':'totalNs';
    const values=labels.map((_,i)=>source.reduce((sum,r)=>sum+r[metric][i],0));
    const min=Math.min(...values),max=Math.max(...values);
    controls.forEach((b,i)=>b.setAttribute('aria-pressed',String(i===index)));
    unit.dataset.metric=index?'scan':'total';
    chart.replaceChildren(...labels.map((name,i)=>{
      const line=node('li'),bar=node('span');
      const value=index?(values[i]/1000).toFixed(2)+' µs':(values[i]/1e6).toFixed(3)+' ms';
      line.dataset.profile=String(i+3);
      if (values[i]===min) line.className='shortest';
      bar.setAttribute('aria-hidden','true');
      bar.style.setProperty('--length',100*values[i]/max+'%');
      line.append(node('span',name),node('b',value),bar);
      return line;
    }));
    const best=labels.filter((_,i)=>values[i]===min).join('・');
    caption.textContent='今回の最短　'+best+'。'+(index?
      '差分を最初に探した時間です。':'復旧までにかかった時間です。');
  }
  display(0);
  const compile=compileMs.map(n=>n+' ms').join(' → ');
  return [detail('Rust・SIMD・ARM を実ゲストで比べる',
    para('第2世代に組み込まれたのは「'+labels[selected-3]+'」です。別の練習用データで選んだ後、同じ未見課題で5方式を比べました。'),
    label('AARCH64  /  追加比較'),unit,
    para('全方式が同じ内容を復元しました。起動ごとに違う6課題を各2回、全方式で試しました。最初の2方式の走査は Python、残りは Rust、Rust Portable SIMD、手書きの ARM 命令です。時間の短い順は入力やCPUで変わります。'),
    para('圧縮しても差分より短くならないと分かったのは計'+runs.length*12+'回中'+runs.reduce((sum,r)=>sum+r.bounded,0)+'回。省いた候補は独立した検証器がすべて試しました。'),
    reading('ライブラリのビルド',compile),
    para('追加比較は世代別の計測とは別に実行しました。各回の起動時に一度行うコンパイルは上の時間に含みません。'))];
}

const seconds = ns => (ns/1e9).toFixed(3)+' 秒';
function buildCosts(cost,wall,index) {
  if (!cost) return [];
  const duration=n=>(n/1e6).toFixed(3)+' ms';
  return [
    reading('この段階の経過時間',seconds(wall)),
    para(index?'順番待ち、親のOSを2回起動する事前検査、今回の起動とビルド、終了処理を含みます。':
      '順番待ち、今回の起動とビルド、終了処理を含みます。'),
    reading('ビルド32工程の実行計',(cost.invokeMs/1000).toFixed(3)+' 秒'),
    para('上の合計にはライブラリの生成を含みます。起動や保存と、下の更新器の計測は別です。'),
    reading('更新器の実験全体',duration(cost.totalNs)),
    reading('準備と事前検査',duration(cost.prepareNs)),
    reading('次の案の作成と選択',duration(cost.chooseNs)),
    reading('未見課題で全世代を比較',duration(cost.holdoutNs)),
    reading('5方式の追加比較と記録',duration(cost.controlsNs)),
    reading(cost.changes?'起動用のソースを更新':'同じソースを再構成',duration(cost.applyNs)),
    reading('転送用に整えたサイズ',cost.framedBytes+' B'),
    para('起動用のソースは、ゲストが生成して読み戻した後、そのOSのビルドに使いました。転送用のサイズは端末内で算出しています。')
  ];
}

function builtImages() {
  const s=selfBuild;
  const last=s.builds-1, costs=s.generationCosts;
  const steps=[
    '初代が修復方法を選び、その都度プログラム全体をコンパイルしました。',
    '初代が作ったOSから起動。検証済みのコンパイル結果を再利用し、次の改良を選びました。',
    '第1世代が作ったOSから起動。共通部分を分けて再利用し、'+
      (costs?'圧縮をさらに省く改良を選びました。':'同じ構成でOSを再現しました。')
  ];
  if (last===4) {
    steps.push('第2世代が作ったOSから起動。更新器のうち、起動時にコンパイルした共通部分を次の修復で使う案を選びました。',
      '第3世代が作ったOSから起動。共通部分を2つ再利用し、転送量で勝てない辞書付き圧縮をさらに'+costs[last].dictionarySkipped+'回省きました。最後に同じOSを再現しました。');
  } else if (costs) steps.push('第2世代が作ったOSから起動。引き継いだ改良で新たな課題を解き、同じ構成でOSを再現しました。');
  const record=detail('自分で作ったOSから、次のOSを作る',
    para('AArch64 仮想マシンの保存記録です。'+s.builds+'回のビルドと'+s.coldBoots+'回の独立起動で、起動元・出力・保存データを照合しました。'),
    repairs(s),reading('全課題の正解',s.solved.map(n=>n+'/12').join(' → ')),
    reading('うち復旧',s.recoveryMs.map(n=>n.toFixed(3)+' ms').join(' → ')),
    reading('順方向',s.forwardMs.map(ms).join(' → ')),reading('逆方向',s.reverseMs.map(ms).join(' → ')),
    reading('各世代の転送量',s.wireBytes.join(' → ')+' B'),
    para('最後の起動で、実ファイルのコピーに加えた6種類の破損を各2回修復。'+generationName(last)+'が前の世代より遅かったのは'+s.regressions[last-1]+'種類でした。時間にはOSのビルドと起動を含みません。'),
    ...(costs?[para('第3世代は異なる3バイトの並びを数え、圧縮しても勝てない候補をさらに'+costs[last].standaloneSkipped+'回省きました。外側の検証器は4方式を毎回試し、選んだ方法と転送内容が一致することを確認しました。')]:[]),
    ...(s.campaign?[
      reading('実験全体の経過時間',seconds(s.campaign.elapsedNs)),
      para('1回の指示で'+s.builds+'世代を試しました。待ち時間と照合を含む合計です。ビルド用の起動'+s.builds+'回、次のビルドに進む前の起動'+s.coldBoots+'回、最後の独立起動'+s.coldBoots+'回を記録しました。各段階の内訳は下の「ビルド」で確認できます。')
    ]:[]),
    ...scannerStudy(s),
    ...steps.map((text,i)=>detail(generationName(i)+'のビルド',para(text),...buildCosts(costs?.[i],s.campaign?.buildCommandsNs[i],i),
      node('small','使用した更新器の SHA-256'),node('code',s.searchHashes[i]),
      node('small','生成したOSの SHA-256'),node('code',s.rawHashes[i]))),
    para(generationName(last-1)+'と'+generationName(last)+'の出力が一致しました。試験用のOSで確認した範囲です。'),
    node('small','世代照合記録の SHA-256'),node('code',s.evidenceSha256));
  record.id='city-build-record';
  return record;
}
function history(entry) {
  return detail('第'+entry.generation+'世代　'+(entry.rolledBack?'復帰済み':entry.faster?'両順で短縮':'速度向上は未確認'),
    ...(entry.activation ? [reading('起動中に切り替え',ms(entry.activation.elapsedMs)),
      reading('旧版で継続した転送',entry.activation.inFlight+' 件')] : []),
    ...(entry.from?[reading(entry.source==='peer'?'取り込んだ案':'祖先の案',entry.from.name),node('code',entry.from.digest)]:[]),
    ...scores(entry.before,entry.after),
    reading('更新ファイルの復旧',pair(count(entry.delivery.before),count(entry.delivery.after))),
    ...entry.cases.map(c=>reading(c.name.replace('system/',''),c.fault)),
    para('1試行 '+entry.budget.ms/1000+'秒・'+entry.budget.requests+'要求・'+entry.budget.bytes/1048576+' MiB まで。旧→新、新→旧の両順で各'+entry.budget.samples+'回。'),
    para('成功数は全試行を通った課題の数です。毎回コードを生成し、親と全バイトが同じ時だけコンパイル結果を再利用します。実行と検査は毎回行います。'),
    para('復旧は処理ごとに積算するため、並行時は経過時間を超えます。'),
    node('code',entry.hash));
}

export function showEvolution(runtime,hint,atlas) {
  const box=el('evolve'), state=updateState(runtime.manifest);
  // The recording never changes during this boot. Keep the owner's
  // selected comparison and expanded details when the atlas finishes opening.
  const recording=el('build-record') ?? builtImages();
  const allowed=state.available && runtime.writable();
  box.replaceChildren(label('AUTOGENESIS / '+state.generation), title('次の更新を、もっと速く。'),
    para('この街の更新器が、実ファイルの取得・検証・コンパイルを計測し、自分の後継を Wasm で作ります。配布の故障は試験の中で起こします。'),
    reading('次の転送に使う版',generationName(state.runningGeneration)),
    ...(state.needsRestart || state.restoreFailed ? [reading('承認した更新器',generationName(state.generation))] : []),
    para(state.active));
  if (!allowed) box.append(para('更新は通常起動の、編集できるタブで行えます。'));
  if (state.from) {
    box.append(reading('第'+state.inheritedAt+'世代で取り込んだ案',state.from.name));
    if (atlas && !atlas.visits.some(e=>e.digest===state.from.digest))
      box.append(para('元の便りは現在無効です。確認済みの版は手元に残り、設定の新たな共有は止まります。'));
  }
  if (state.restoreFailed) {
    box.append(para('このタブで問題のある更新器を停止しました。復帰を保存できなかったため、ブラウザの保存容量や権限を確認してから前の更新器に戻してください。'));
  } else if (state.canCompare) {
    if (state.activation) box.append(reading('切り替えにかかった時間',ms(state.activation.elapsedMs)),
      reading('旧版で継続した転送',state.activation.inFlight+' 件'));
    box.append(para((state.activation?'作業を続けたまま切り替えました。':'新しい更新器で起動しました。')+
      '初見の4課題を親と子に渡し、さらに次の修正を作れるか比べます。'),
      action('evaluate','未見の4課題を解く',true,!allowed),
      detail('途中で人が手を貸したら',para('介入があった評価では前版に戻します。'),
        row(action('old-help','旧版に助言'),action('new-help','新版に助言')),
        row(action('old-patch','旧版にパッチ'),action('new-patch','新版にパッチ'))));
  } else if (state.undecided) {
    const e=state.comparison;
    box.append(para('初見の4課題をすべて解きました。両方の順序での短縮は確認できませんでした。この版を使い続けるか、前の更新器に戻すかを選んでください。'),
      ...scores(e.before,e.after),action('keep','この版を使い続ける',true,!allowed));
  } else if (state.needsRestart) {
    if (state.canActivate) box.append(
      para('新しい更新器で同じカーネルを取得・照合し、次の転送から切り替えます。未保存のメモはそのままです。開始済みの転送は旧版で続けます。'),
      action('activate','このまま切り替える',true,!allowed));
    box.append(para('再起動する場合は、メモを保存し、実行中の作業を終えてください。'),
      action('restart','保存を確認して再起動',!state.canActivate,!allowed));
  } else if (state.proposal) {
    const p=state.proposal, other=state.training.candidates.find(c=>c.complete && c.hash!==p.hash);
    box.append(label(p.source==='peer'?'隣の街の案を再試験':'この街の提案'),para(p.reason),para(p.summary),
      ...(p.improved?[]:[para('全問を解きましたが、両方の順序での短縮は確認できませんでした。このまま承認するか、もう一度測れます。')]),
      ...(p.from?[reading('提案した街',p.from.name),para('評価完了までに撤回の便りを受け取ると候補を取り消します。')]:[]),
      ...scores(p.before,p.after),
      detail('確認した変更',para('配布モジュールの転送方法と次の探索の並列数。取得元と検証条件は固定です。'),node('code',p.hash)),
      action('approve','この更新器を承認',true,!allowed));
    if (other) box.append(action('choose',(other.source==='peer'?'訪問先の案':'この街の案')+'に替える',false,!allowed));
    if (!p.improved && state.remaining>=4)
      box.append(action(hint && state.training.from?'hint':'train','もう一度測る',false,!allowed));
  } else {
    const e=state.comparison?.evolution;
    if (e) box.append(node('h3','同じ未見課題を3世代で解いた時間'),generations(e),
      para(e.faster?'両順とも全問を解き、世代ごとに短縮しました。':'全世代での短縮は再現していません。'));
    if (state.lastRollback && (state.comparison?.rolledBack || !state.comparison)) box.append(para('前版に復帰しました。'+state.lastRollback.reason));
    if (state.training && !state.comparison) box.append(para(state.training.reason));
    if (allowed && state.remaining<4) {
      box.append(para('今回の配布で使える未見のアプリは残り'+state.remaining+'件です。4件ずつの試験はここまで。次の配布でまた試せます。'),
        action('to-quest','描画の改善に挑戦する'));
    } else {
      box.append(action('train',state.generation?'さらに後継を作る':'測って後継を作る',true,!allowed));
      if (hint) box.append(action('hint',hint.name+' の案も含めて比べる',false,!allowed));
    }
  }
  if (state.training?.candidates?.some(c=>c.source==='peer')) {
    if (state.training.retired) box.append(para('訪問先の案は取り下げられました。'));
    box.append(detail('持ち帰った案を比べた結果',...state.training.candidates.flatMap(c=>[
      reading(c.source==='peer'?'訪問先の案':'この街の案',c.hash===state.training.selected?'選択':c.improved?'改善あり':c.complete?'短縮は未確認':'見送り'),
      ...scores(c.before,c.after)
    ])));
  }
  if (state.canRollback) box.append(action('rollback','前の更新器に戻す',false,!allowed));
  if (state.history.length) box.append(node('h3','この街の試験記録'),...[...state.history].reverse().map(history));
  box.append(recording, detail('実ゲストでの'+selfBuild.builds+'世代の記録',para('保存した別実験です。匿名の AArch64 ゲストで更新器自体を組み直し、起動するたびに新しい課題を出しました。'),
    generations(guestChronicle),para(guestChronicle.caption),
    reading('順方向',guestChronicle.forwardMs.map(ms).join(' → ')),
    reading('逆方向',guestChronicle.reverseMs.map(ms).join(' → ')),
    reading('復旧',guestChronicle.recoveryMs.map(ms).join(' → ')),
    reading('計測中の提供パッチ',guestChronicle.patches+'件'),
    para('保存した検証結果の SHA-256'),node('code',guestChronicle.evidenceSha256)),
    para('新しい配布では初代から試します。課題を使い切ったら同じ問題を初見として再利用しません。'));
}

export async function evolve(command,runtime,progress,hint) {
  if (!runtime.writable()) throw Error('更新には編集できるタブが必要です。');
  if (command==='train' || command==='hint') {
    const state=await trainUpdate(runtime.manifest,progress,command==='hint'?hint:null);
    return !state.proposal?'有利な変更が見つからず、現行版を保ちました。':state.proposal.improved?
      '修正を生成し、親と比較しました。':'修正を生成しました。短縮は確認できませんでした。';
  }
  if (command==='choose') {
    await chooseUpdate();
    return '候補を替えました。';
  }
  if (command==='approve') {
    await approveUpdate();
    return '承認を記録しました。起動中の作業は続けられます。';
  }
  if (command==='activate') {
    await activateUpdate(runtime.manifest);
    return '更新器を切り替えました。未見の4課題で評価できます。';
  }
  if (command==='restart') {
    if (runtime.unsaved()) throw Error('保存前の文章か動作中のアプリがあります。作業を終えてから再起動してください。');
    sessionStorage.setItem('kagiroi.city.restore-tab','evolve');
    // An entry link (including a signed proposal) must not override the
    // pending evaluation on the next boot, or resubmit a previous visit.
    if (location.hash.startsWith('#city/')) window.history.replaceState(window.history.state,'','#city');
    location.reload();
    return '新版で起動しています。';
  }
  if (command==='keep') {
    await keepUpdate();
    return 'この版を使い続けます。短縮は未確認のままです。';
  }
  if (command==='rollback') {
    await rollbackUpdate();
    return '前の更新器に戻しました。';
  }
  if (command==='evaluate') {
    const state=await compareUpdate(runtime.manifest,progress);
    return state.comparison?.rolledBack?'前版に復帰しました。':state.comparison?.faster?
      '初見の課題をすべて解き、両順とも短縮しました。':state.undecided?
      '初見の課題をすべて解きました。短縮は確認できませんでした。':'復旧できた件数が増えました。時短は未確認です。';
  }
  if (/^(old|new)-(patch|help)$/.test(command)) {
    noteUpdateIntervention(command.startsWith('old')?'before':'after',command.endsWith('patch'));
    return '介入を記録しました。';
  }
  throw Error('更新の操作が不明です。');
}
