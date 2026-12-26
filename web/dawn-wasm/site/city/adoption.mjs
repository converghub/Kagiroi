import { openAtlas } from './letters.mjs';
import { updateState } from './updater.mjs';
import { recordWait } from './timing.mjs';

// Only the local approval path can mint this proof. A URL contributes at
// most a fixed recipe and attribution, never a yes vote or measurements.
export function adoption(runtime,model,residents,render,notify) {
  let ledger, opening, approved, switched, disposed=false, sequence=0;
  const remembered='kagiroi.city.atlas.'+model.build;
  function writable() { return !disposed && runtime.writable(); }
  function verified(trial,origin,digest) {
    const proof=approved;
    return writable() && proof?.trial.plan===switched && proof.origin===origin && proof.digest===digest &&
      Object.entries(proof.trial).every(([key,value])=>trial[key]===value);
  }
  async function open() {
    if (!opening) {
      opening=(async()=>{
        const atlas=await openAtlas(model.build,{writable,verified});
        const snapshot=await atlas.snapshot();
        if (disposed) return;
        if (snapshot.active && writable()) {
          const vote=await runtime.install(snapshot.active.plan);
          switched=vote.active;
        }
        model.atlas=snapshot;
        ledger=atlas;
        if (writable()) {
          try { localStorage.setItem(remembered,'1'); } catch { /* IDB still owns this session */ }
        }
        render();
      })().catch(e=>{ opening=null; throw e; });
    }
    await opening;
    if (!ledger || disposed) throw Error('街の記録は閉じられました。');
    return ledger;
  }
  function proof() {
    const {comparison:test,proposal,origin}=model;
    if (!writable() || model.recorded || model.visiting || model.atlas?.active ||
      !test?.pixels || proposal?.plan!==test.plan || (origin && origin.plan!==test.plan))
      throw Error('この街の比較を通った描画方法を選んでください。');
    return Object.freeze({
      origin:origin?.id ?? null, digest:origin?.digest ?? null,
      trial:Object.freeze({run:test.run,plan:test.plan,author:proposal.author,
        before:test.before.median,after:test.after.median,samples:test.samples,pixels:true,
        ...(test.faster?{}:{faster:false})})
    });
  }
  async function signer() {
    const atlas=await open();
    if (!model.atlas?.signed) {
      if (model.atlas?.legacy) {
        if (!writable() || !globalThis.confirm('旧版の鍵と受信履歴は保存したまま、新しい街のID（ML-DSA-87）を作成しますか？以前の署名や採用は引き継ぎません。'))
          throw Error('新しいIDの作成を取りやめました。');
        await atlas.migrateSigner();
      } else await atlas.prepareSigner();
      model.atlas=await atlas.snapshot();
      render();
    }
    return atlas;
  }
  function log(adopted) {
    const test=model.comparison;
    if (model.survey && !model.origin && test && model.proposal?.author!=='owner') {
      residents.record({observationRun:model.survey.run,run:test.run,plan:test.plan,before:test.before.median,
        after:test.after.median,pixels:test.pixels,adopted});
    }
  }
  async function save(target,ticket) {
    try {
      if (ticket!==sequence || target.trial.plan!==switched) throw Error('描画方法が変わりました。');
      approved=target;
      if (target.origin) await ledger.adopt(target.origin,target.trial);
      else {
        const {hint,from,comparison}=updateState();
        const active=hint && from && (await ledger.snapshot()).visits.some(e=>e.kind==='offer'
          && e.hint && e.id===from.id && e.digest===from.digest);
        // A retired upstream cannot make us uninstall an independently
        // tested version. Stop forwarding its settings in new letters.
        const origin=active ? {letter:from.digest,parent:comparison.parent,child:comparison.hash} : null;
        await ledger.offer(target.trial,from && !active?null:hint,origin);
      }
      model.atlas=await ledger.snapshot();
      if (ticket!==sequence || model.atlas.active?.trial.run!==target.trial.run)
        throw Error('採用した記録と描画が一致しません。');
      log(true);
    } catch (error) {
      if (writable() && ticket===sequence) {
        await runtime.install(0);
        switched=0;
        const current=await ledger.snapshot();
        if (current.active?.trial.run===target.trial.run) await ledger.withdraw();
        model.atlas=await ledger.snapshot();
      }
      throw error;
    } finally {
      approved=null;
      model.armed=null;
      render();
    }
  }
  async function install(arm) {
    if (model.armed || model.signing) throw Error('切替が終わるまでお待ちください。');
    await open();
    const target=proof(), ticket=++sequence;
    await signer();
    if (!writable() || sequence!==ticket || target.trial.run!==model.comparison?.run)
      throw Error('描画の採用条件が変わりました。もう一度確認してください。');
    const start=performance.now();
    const vote=await runtime.install(target.trial.plan,arm);
    recordWait('apply',performance.now()-start);
    switched=vote.active;
    if (arm) {
      model.armed={target,ticket};
      render();
      location.hash='notes';
    } else await save(target,ticket);
  }
  async function withdraw() {
    if (!writable() || model.signing) throw Error('切替が終わるまでお待ちください。');
    const atlas=await open();
    const previous=switched;
    ++sequence;
    const start=performance.now();
    await runtime.install(0);
    switched=0;
    model.armed=null;
    try {
      if (model.atlas.active) await atlas.withdraw();
    } catch (error) {
      if (previous) switched=(await runtime.install(previous)).active;
      throw error;
    }
    model.atlas=await atlas.snapshot();
    recordWait('restore',performance.now()-start);
  }
  async function visit(input) {
    if (model.armed || model.signing) throw Error('切替を終えてから訪問してください。');
    const atlas=await open();
    if (model.atlas?.legacy) await signer();
    const entry=await atlas.visit(input);
    model.atlas=await atlas.snapshot();
    return entry;
  }
  function transition(data) {
    if (disposed) return;
    switched=data.active;
    const armed=model.armed;
    if (data.event==='switched' && armed && switched===armed.target.trial.plan) {
      recordWait('apply',data.ms);
      model.hot='変換中に切り替えました。続けて入力すると故障時の復帰を確認できます。';
      model.signing=save(armed.target,armed.ticket).catch(error=>notify(error.message,true))
        .finally(()=>{ model.signing=null; render(); });
    } else if (data.event==='recovered') {
      recordWait('restore',data.ms);
      model.hot='1画素の相違を検出し、採用した正常版へ自動で戻りました。';
    } else if (data.event==='fallback') {
      sequence++;
      approved=null;
      model.armed=null;
      model.hot='描画処理に失敗したため初期版に戻りました。';
      const ready=model.signing;
      model.signing=(async()=>{
        await ready;
        if (!writable() || !ledger) return;
        const state=await ledger.snapshot();
        if (state.active) await ledger.withdraw();
        model.atlas=await ledger.snapshot();
        notify(model.hot,true);
      })().catch(error=>notify(error.message,true)).finally(()=>{model.signing=null;render();});
    } else if (data.event==='rejected') {
      model.armed=null;
      notify('切替を見送りました。'+data.reason,true);
    }
    render();
  }
  function resume() {
    let seen;
    try { seen=localStorage.getItem(remembered); } catch { return; }
    if (seen && writable()) open().catch(e=>notify(e.message,true));
  }
  return {open,signer,resume,install,withdraw,visit,log,transition,
    destroy() { sequence++; approved=null; disposed=true; }};
}
