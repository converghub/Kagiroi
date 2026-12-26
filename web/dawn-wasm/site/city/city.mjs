import { spatialTransition } from '../spatial/transition.mjs';
import { layout, tabs, el, node, downloadLetter } from './shell.mjs';
import { mountMap } from './map.mjs';
import { showQuest } from './quest.mjs';
import { showRoads, sendLetter } from './roads.mjs';
import { compareLineage, historicalOffer, linkedToken, tokenLimit, urlLimit } from './letters-wire.mjs';
import { mountResidents } from './residents.mjs';
import { mountCouncil } from './council.mjs';
import { mountMorning } from './morning.mjs';
import { closeTicket, issueTicket, loadHelper, saveHelper } from './consultation.mjs';
import { mountPanel } from './wait-panel.mjs';
import { mountWorkshop } from './workshop.mjs';
import { showEvolution, evolve } from './evolution-view.mjs';
import { reference } from './update-links.mjs';
import { receiveUpdateNotice } from './updater.mjs';
import { publicVisits } from './visitors.mjs';
import { adoption } from './adoption.mjs';
import { experiment } from './laboratory.mjs';

const build=new URL('../',import.meta.url).pathname.split('/').at(-2);
const tabIds=tabs.map(([id])=>id);
const resumeKey='kagiroi.city.restore-tab';
function navigation() {
  const ns='http://www.w3.org/2000/svg';
  for (const [id,title,d] of tabs) {
    const tab=node('button');
    const svg=document.createElementNS(ns,'svg');
    const path=document.createElementNS(ns,'path');
    svg.setAttribute('viewBox','0 0 24 24');
    svg.setAttribute('aria-hidden','true');
    path.setAttribute('d',d);
    svg.append(path);
    tab.dataset.do='to-'+id;
    tab.setAttribute('aria-controls','city-'+id);
    tab.append(svg,node('span',title));
    el('tabs').append(tab);
  }
}

export function mountCity(runtime) {
  const root=el('root');
  layout(root);
  navigation();
  const controller=new AbortController(), {signal}=controller;
  const model={build,selected:-1,tab:'quest',incoming:'',atlas:null};
  let busy=false, running, map;
  const writable=()=>!signal.aborted && runtime.writable();
  const residents=mountResidents(el('people'), {writable,onChange:()=>map?.refresh()});
  const meeting=document.createElement('div');
  meeting.id='city-meeting';
  el('people').prepend(meeting);
  function gather() {
    tab('people');
    meeting.scrollIntoView({block:'start'});
  }
  let recoveryWindow,opening=false;
  async function recovery(event) {
    if(opening || signal.aborted) return;
    opening=true;
    const route=location.hash;
    try {
      recoveryWindow??=await import('./recovery-window.mjs');
      if(signal.aborted || route!==location.hash) {opening=false;return;}
      recoveryWindow.openRecovery({signal,build,writable,signer:store.signer,kernel:runtime.manifest.kernel,
        event,book:event?null:runtime.notebook,done:()=>{opening=false;}});
    } catch {
      opening=false;
      const notice='復元画面を開けませんでした。';
      if(event) status(notice);
      else document.getElementById('status').textContent=notice;
    }
  }
  document.getElementById('rescue').addEventListener('click',()=>recovery(),{signal});
  const morning=mountMorning({
    signal,writable,device:runtime.usage?.open,calculations:runtime.calculations,
    onChange(list,all) {
      const redisplay=map?.atBuilding()?.kind==='compiler' && model.tab==='quest';
      model.inventions=list;
      model.destinations=all;
      map?.refresh();
      if (redisplay) showSelection(writable());
      council.refresh();
    },
    land(id) {home();map.land(id);},
    meeting:gather,recovery,
    drawing() {
      tab('tools');
      el('workshop').querySelector('details').open=true;
      el('workshop').querySelector('.cad-installed')?.scrollIntoView({block:'start'});
    }
  });
  const council=mountCouncil(meeting,{signal,getRecord:morning.getRecord});
  const panel=mountPanel(el('panel-host'),document.getElementById('wait-dock'),{writable});
  const store=adoption(runtime,model,residents,render,status);
  runtime.calculations?.connect(store.signer);
  const review=document.getElementById('review-local'), delivery=document.getElementById('review-delivery');
  let reviewing;
  // One explicit request, independently owned by the tab across renderer
  // changes. No text or keyboard event is an input to this consultation.
  review.addEventListener('click',async()=>{
    if(!model.survey || !model.armed || !residents.canReview() || reviewing || review.disabled)return;
    review.disabled=true;
    delivery.hidden=false;
    delivery.textContent='このMacの住人が調査中です。入力を続けられます。';
    delivery.dataset.state='waiting';
    const job=reviewing=new AbortController();
    const timer=setTimeout(()=>job.abort(),48000);
    try {
      const method=await residents.review(model.survey,job.signal);
      if(reviewing!==job || signal.aborted)return;
      delivery.dataset.state='received';
      delivery.textContent='相談の返事 ・ '+method+'。この返事では設定を変更しません。';
    } catch {
      if(reviewing===job && !signal.aborted) {
        delivery.dataset.state='error';
        delivery.textContent='このMacで相談できませんでした。自動での再送はありません。';
      }
    } finally {
      clearTimeout(timer);
      if(reviewing===job)reviewing=null;
    }
  },{signal});
  const workshop=mountWorkshop(el('workshop'),document.getElementById('craft-dock'),
    {build,writable,openAtlas:store.signer,signal,onCad:morning.installed});
  map=mountMap(runtime,model,residents,id=>{
    model.selected=id;
    map.refresh();
    if (!busy && model.tab==='quest') showSelection(writable());
  },visit,status,morning.reveal,error=>passage.recover(error));

  function status(message='',error=false) {
    el('status').textContent=message;
    el('status').classList.toggle('city-error',error);
    el('status').hidden=!message;
    if(error && message && !root.hidden)map?.menu(true);
  }
  function showSelection(canWrite) {
    if (model.armed || model.ticket || !runtime.calculations?.display(map.atBuilding()))
      showQuest(model,canWrite);
  }
  function render() {
    if (signal.aborted) return;
    const canWrite=writable() && !model.signing;
    map.refresh();
    if (root.hidden) return;
    for (const id of tabIds) el(id).hidden=id!==model.tab;
    for (const b of el('tabs').children) {
      if (b.dataset.do==='to-'+model.tab) b.setAttribute('aria-current','page');
      else b.removeAttribute('aria-current');
    }
    if (model.tab==='quest') showSelection(canWrite);
    if (model.tab==='roads') showRoads(model,canWrite);
    if (model.tab==='evolve') showEvolution(runtime,model.hint,model.atlas);
    if (model.tab==='tools') { panel.refresh();workshop.refresh(); }
  }
  function tab(id) {
    if (!tabIds.includes(id)) return;
    map.menu(true);
    model.lineage=null;
    if (id!=='roads') model.visiting=model.past=null;
    if (id!=='quest') model.recorded=null;
    model.tab=id;
    status();
    render();
    el('panels').scrollTop=0;
  }
  function reset() {
    closeTicket(model);
    reviewing?.abort();reviewing=null;
    review.hidden=delivery.hidden=true;
    Object.assign(model,{origin:null,proposal:null,survey:null,comparison:null,hot:null});
    for (const canvas of el('exhibit').querySelectorAll('canvas'))
      canvas.getContext('2d',{willReadFrequently:true}).clearRect(0,0,canvas.width,canvas.height);
  }
  function visit(id) {
    const event=model.atlas?.visits.find(e=>e.id===id);
    if (!event) return;
    model.past=null;
    model.visiting=event;
    tab('roads');
    map.focus(2);
  }
  function home() {
    model.visiting=model.past=null;
    model.recorded=null;
    map.focus(-1);
    tab(model.tab);
  }
  const header=document.querySelector('header'),line=document.getElementById('desktop-line');
  const embedded=window.top!==window;
  let inside=false;
  const passage=spatialTransition({desktop:document.getElementById('desktop-controls'),space:root,scene:map,signal,
    motionAllowed:runtime.motionAllowed,
    ownership(visible) {
      inside=visible;
      runtime.cityVisibility(visible,root.classList.contains('city-wide'));
      header.inert=true;
      document.body.classList.toggle('in-city',visible);
      if(!embedded)document.title=visible?'記憶を編む街 ・ Kagiroi':'Kagiroi Dawn';
    },
    failed(error) {
      console.warn('街の表示を中断しました。',error.message);
      if(!embedded)location.replace('#dawn');
      document.getElementById('desktop-status').textContent='街を描画できませんでした。表示領域を確認して、もう一度開いてください。';
    },
    focus(visible) {
      header.inert=false;
      if(document.querySelector('dialog:modal'))return;
      if(visible) el('flight').focus({preventScroll:true});
      else if(!line.disabled && document.getElementById('tool-window').hidden && matchMedia('(pointer:fine)').matches)
        line.focus({preventScroll:true});
    }});
  // Entry links still address a particular tool. Once mounted in the site,
  // switching the working view must never navigate the frame or its parent.
  function switchView(visible) {
    const hash=visible?'#city':'#dawn';
    if(!embedded || !document.getElementById('tool-window').hidden) {
      location.hash=hash;
      return;
    }
    route(true,hash);
    window.dispatchEvent(new Event('dawnviewchange'));
  }
  function route(event,hash=location.hash) {
    model.past=null;
    const fromDesktop=Boolean(event) && !inside, panel=root.hasAttribute('data-panel');
    const visible=/^#city(?:\/|$)/.test(hash);
    if(!visible)map.closeHistory();
    if(!passage.change(visible,Boolean(event || embedded) && ['','#dawn','#city'].includes(hash)))return;
    morning.close();
    if (!visible) {
      if (el('guide').open) el('guide').close();
      running?.abort();
      return;
    }
    // A standalone city bookmark opens the notebook with the map, as do
    // shared investigations. Entering from the desktop starts in flight.
    if(hash.startsWith('#city/') || (!event && !embedded))map.menu(true);
    const studyRoute=hash==='#city/study';
    const buildRoute=hash==='#city/generations';
    if (hash==='#city/compiler' && runtime.calculations) {
      home();
      tab('quest');
      map.ready().then(ok=>{
        if (!ok || !inside || signal.aborted || location.hash!=='#city/compiler') return;
        history.replaceState(history.state,'','#city');
        const {ready,id,depth}=runtime.calculations.state();
        if (ready && depth) map.land(id);
      });
    } else if (hash==='#city/morning' || hash==='#city/meeting') {
      const report=hash==='#city/morning';
      history.replaceState(history.state,'','#city');
      // Back on the desktop, the city is as it was before the report.
      if (report) morning.show(fromDesktop?()=>{if(!panel)map.menu(false);switchView(false);}:null);
      else gather();
    } else if (studyRoute || buildRoute) {
      tab('evolve');
    } else if (hash==='#city/roads') {
      tab('roads');
    } else if (hash.startsWith('#city/tool/')) {
      tab('tools');
      workshop.receive(linkedToken(hash,'#city/tool/'));
    } else if (hash.startsWith('#city/')) {
      model.incoming=linkedToken(hash,'#city/');
      model.visiting=null;
      tab('roads');
    } else {
      try {
        const restore=sessionStorage.getItem(resumeKey);
        if (restore) { sessionStorage.removeItem(resumeKey); tab(restore); }
      } catch { /* Read-only storage still allows flight. */ }
    }
    render();
    if (studyRoute || buildRoute) {
      const record=el('build-record');
      const study=studyRoute?record.querySelector('.city-scan')?.closest('details'):null;
      record.open=true;
      if (study) study.open=true;
      (study ?? record).scrollIntoView({block:'start'});
    }
    if (writable()) store.open().catch(error=>status(error.message,true));
  }
  function callable() {
    if (!writable() || model.armed || model.signing)
      throw Error('編集できるタブで、切替試験を終えてから操作してください。');
  }
  async function measure(plan, past=null) {
    const compare=plan!==null;
    const exhibit=el('exhibit');
    const canvases=exhibit.querySelectorAll('canvas');
    if (!past) {
      exhibit.hidden=false;
      exhibit.lastElementChild.hidden=!compare;
    }
    running=new AbortController();
    map.pause(true);
    try {
      const result=await experiment(runtime.module,plan,past?Array.from(canvases,c=>c.cloneNode(false)):canvases,
        (i,n)=>status((compare?'全画素を照合中 ':'メモを計測中 ')+i+' / '+n),running.signal,runtime.manifest.outline);
      // A comparison inspired by an old edition must not displace a
      // pending local approval or mint a receipt in this edition.
      if (past) {
        if (past===model.past) past.test=result;
        return;
      }
      if (compare) {
        model.comparison=result;
        store.log(false);
      } else model.survey=result;
    } finally { running=null; map.pause(false); }
  }
  async function command(name,file) {
    if (name==='help') return el('guide').showModal();
    if (name==='tour') return map.tour();
    if (name==='sky') return map.overview();
    if (name==='home' || name==='current') return home();
    if (name==='morning') return morning.show();
    if (name==='record' && map.atBuilding()) return morning.read(map.atBuilding());
    if (name==='record') return model.recorded || model.visiting ? home() : el('file').click();
    if (name==='archive') {
      await map.archive(file);
      tab('quest');
      return '保存した記録をこの端末で開きました。';
    }
    if (name.startsWith('to-')) return tab(name.slice(3));
    if (name.startsWith('peer-')) return visit(name.slice(5));
    if (name==='note') { location.hash='notes'; return; }
    if (name==='copy' || name==='save-letter') return sendLetter(model,name==='save-letter');
    if (name==='past-close') {
      model.past=null;
      model.incoming='';
      if (location.hash.startsWith('#city/')) history.replaceState(history.state,'','#city/roads');
      return;
    }
    if (name==='cancel' || name==='withdraw') {
      await store.withdraw();
      reset();
      return name==='cancel'?'切替試験を終了しました。':'初期の描画方法に戻しました。撤回の便りを往来から渡せます。';
    }
    callable();
    if (name.startsWith('feature-') && model.tab==='roads' && !model.visiting && !model.past)
      return exchangeFeature(name,file);
    if (name==='save-return' && model.tab==='roads' && model.visiting?.origin) {
      const branch=model.visiting;
      const atlas=await store.open();
      const token=await atlas.returnUpdate(branch.digest,runtime.manifest);
      model.atlas=await atlas.snapshot();
      if (!writable() || model.visiting!==branch || !model.atlas.returns.some(r=>r.outgoing===token))
        throw Error('提案が変わりました。もう一度訪問してください。');
      downloadLetter(token,atlas.name+'-往復報告');
      return '往復報告を保存しました。自動送信は行いません。';
    }
    if (name==='check-lineage' && model.tab==='roads' && model.visiting?.origin) {
      const card=model.visiting;
      const result=await compareLineage(card,el('ancestor').value,build);
      if (model.visiting===card && !signal.aborted) model.lineage=result;
      return;
    }
    if (name==='past-read' && model.tab==='roads') {
      const input=model.incoming;
      const card=await historicalOffer(input,build);
      if (input!==model.incoming || model.tab!=='roads' || signal.aborted) return;
      model.past={card,test:null};
      return;
    }
    if (name==='past-compare' && model.tab==='roads' && model.past) {
      model.past.test=null;
      return measure(model.past.card.plan,model.past);
    }
    if (name==='load-letter') return el('letter').click();
    if (name==='letter') {
      if (file.size>urlLimit) throw Error('便りのサイズが大きすぎます。');
      model.incoming=await file.text();
      return '署名を確認すると訪問できます。';
    }
    if (name==='destinations' && model.tab==='roads') {
      model.publicVisits=await publicVisits(build,AbortSignal.any([signal,AbortSignal.timeout(12000)]));
      return '2つの署名を照合しました。訪問する街を選んでください。';
    }
    if (name==='visit' || /^destination-[01]$/.test(name)) {
      const offered=name==='visit'?model.incoming:model.publicVisits?.[Number(name.at(-1))]?.token;
      const event=await store.visit(offered);
      if (name==='visit') {
        model.incoming='';
        if (location.hash.startsWith('#city/')) history.replaceState(history.state,'','#city');
      }
      if (model.hint?.id===event.id) model.hint=null;
      if (model.origin?.id===event.id) reset();
      if (event.kind==='return') {
        home();
        return '元の街に戻った更新器の報告を照合しました。この街の設定は変わりません。';
      }
      const notice=await receiveUpdateNotice(event);
      if (event.kind==='withdraw') return notice || '撤回を記録し、光の道を閉じました。';
      visit(event.id);
      if (notice) return notice;
      return event.kind==='receipt'?'再現報告を確認しました。光の道がつながりました。':'署名を確認しました。まだ採用していません。';
    }
    if (name==='use-hint') {
      model.hint=reference(model.visiting);
      tab('evolve');
      return 'この街の通常案と一緒に、受け取った設定を試せます。';
    }
    if (name==='test-letter') {
      if (model.atlas.active || model.visiting?.kind!=='offer') throw Error('先に現在の採用を解除してください。');
      reset();
      model.origin=model.visiting;
      model.proposal={author:model.origin.trial.author,plan:model.origin.plan,messages:[]};
      tab('quest');
      map.focus(2);
      return;
    }
    if (model.tab==='evolve') {
      map.pause(true);
      try { return await evolve(name,runtime,status,model.hint); }
      finally { map.pause(false); }
    }
    if (model.tab!=='quest' || model.atlas?.active || model.recorded) return;
    if (name==='reset') return reset();
    if (model.ticket) {
      if (name==='drop-ticket') return closeTicket(model);
      if (name==='load-helper') return loadHelper(model);
      if (name==='save-helper' && model.helper) return saveHelper(model);
      if (name==='accept-ticket') {
        model.proposal=residents.receiveTicket(model.ticket,model.answer,model.survey);
        model.comparison=null;
        closeTicket(model);
        return '手渡しで案を受け取りました。採用前にこの街で比べてください。';
      }
      return;
    }
    if (name==='ticket' && model.survey && !model.proposal && !model.origin)
      return issueTicket(residents,model);
    if (name==='survey') {
      reset();
      map.focus(2);
      await measure(null);
      return '計測が終わりました。住人と一緒に軽くしましょう。';
    }
    if (name==='consult' && model.survey && !model.origin) {
      status('住人が計測結果を調べています。');
      model.proposal=await residents.consult(model.survey);
      model.comparison=null;
      return;
    }
    if (/^plan-[123]$/.test(name) && !model.origin) {
      model.proposal={plan:Number(name.slice(5)),author:'owner',messages:[]};
      model.comparison=null;
      return;
    }
    if (name==='compare' && model.proposal) {
      model.comparison=null;
      await measure(model.proposal.plan);
      return model.comparison.faster?'両方の順序で短縮を確認しました。':'見た目は一致しました。速度向上は未確認です。';
    }
    if (name==='arm' || name==='adopt') {
      await store.install(name==='arm');
      review.hidden=!(model.armed && model.survey && residents.canReview());
      review.disabled=false;
      review.title='メモを送らず、最初の調査の集計と過去の候補番号で相談します。';
      return name==='arm'?'日本語の変換を待っています。':'メモの描画方法を切り替えました。';
    }
  }
  async function exchangeFeature(name,file) {
    if (name==='feature-load') { status(); return el('feature-file').click(); }
    if (name==='feature-dismiss') { model.featureDraft=null; return; }
    const atlas=await store.open();
    const state=model.atlas.feature;
    const draft=model.featureDraft;
    if (name==='feature-open') {
      model.featureDraft=null;
      if (file.size>tokenLimit) throw Error('復元の便りが大きすぎます。');
      const token=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(await file.arrayBuffer());
      const event=await atlas.previewFeature(token);
      model.featureDraft={event,token};
      return '署名を確認しました。この街の復元手順は変わりません。';
    }
    if (name==='feature-save') {
      const token=await atlas.exportFeature(state?.outgoing);
      downloadLetter(token,atlas.name+'-復元-'+(state.own?.kind ?? 'withdraw'));
      return '署名したファイルを保存しました。自動送信は行いません。';
    }
    if (name==='feature-record' && draft) await atlas.recordFeature(draft.event.digest,draft.token);
    else if (name==='feature-withdraw' && state?.own) await atlas.withdrawFeature(state.own.digest);
    else if (name==='feature-advance') {
      const expected=draft?.event.digest ?? state?.peer?.digest ?? null;
      await store.signer();
      await atlas.advanceFeature(expected,draft?.token ?? null);
    } else return;
    model.featureDraft=null;
    model.atlas=await atlas.snapshot();
    if (name==='feature-record') return '署名と試験結果を照合し、履歴に記録しました。';
    return name==='feature-withdraw'?'復元手順を外しました。相手に撤回の便りを渡してください。':
      '欠損255通りを調べ、復元できる場合が増えました。新しい手順を保存して相手に渡せます。';
  }
  async function run(name,file) {
    if (busy || signal.aborted) return;
    if (['record','morning','load-letter','feature-load','copy','save-letter','help','tour','sky'].includes(name)) {
      try { const message=await command(name,file); if (message) status(message); }
      catch (error) { status(error.message,true); }
      return;
    }
    busy=true;
    status();
    el('panels').inert=true;
    el('side').setAttribute('aria-busy','true');
    try {
      const message=await command(name,file);
      status(message);
    } catch (error) { status(error.message,true); }
    finally {
      busy=false;
      el('panels').inert=false;
      el('side').removeAttribute('aria-busy');
      render();
      if (name==='compare') el('result').scrollIntoView({block:'nearest'});
      else if (name.startsWith('feature-')) el('features')?.scrollIntoView({block:'nearest'});
      else if (name==='check-lineage') el('lineage')?.scrollIntoView({block:'nearest'});
      else if (['consult','plan-1','plan-2','plan-3'].includes(name) || (name==='accept-ticket' && !model.ticket))
        el('challenge').querySelector('.city-primary')?.scrollIntoView({block:'nearest'});
      else if (['survey','reset','ticket','drop-ticket','adopt','withdraw','approve','evaluate','train','rollback',
        'past-read','past-compare','past-close'].includes(name))
        el('panels').scrollTop=0;
    }
  }
  root.addEventListener('click',event=>{
    const button=event.target.closest('button[data-do]');
    if (button && !button.disabled) run(button.dataset.do);
  },{signal});
  root.addEventListener('input',e=>{
    if (e.target.id==='city-incoming') model.incoming=e.target.value;
    if (e.target.id==='city-answer' && model.ticket) model.answer=e.target.value;
  },{signal});
  root.addEventListener('keydown',e=>{
    if(e.key.toLowerCase()==='h' && !e.repeat && !e.isComposing && !e.ctrlKey && !e.metaKey && !e.altKey &&
        e.target.closest('#city-map button,#city-map a')){
      e.preventDefault();
      el('wide').click();
      return;
    }
    if(e.key==='Escape' && root.classList.contains('city-wide') && !el('guide').open && !e.isComposing){
      e.preventDefault();
      el('wide').click();
    }
  },{signal});
  root.addEventListener('change',e=>{
    if (e.target.id==='city-feature-file' && e.target.files[0]) {
      run('feature-open',e.target.files[0]);
      e.target.value='';
    }
    if (['city-file','city-letter'].includes(e.target.id) && e.target.files[0]) {
      run(e.target.id==='city-file'?'archive':'letter',e.target.files[0]);
      e.target.value='';
    }
  },{signal});
  el('map').addEventListener('dragover',e=>e.preventDefault(),{signal});
  el('map').addEventListener('drop',e=>{
    e.preventDefault();
    if (e.dataTransfer.files.length!==1)return;
    const file=e.dataTransfer.files[0];
    if(/\.json$/i.test(file.name))void map.loadHistory(file);
    else run('archive',file);
  },{signal});
  addEventListener('keydown',event=>{
    if(event.defaultPrevented || event.isComposing || event.repeat || event.altKey || event.ctrlKey ||
        event.metaKey || event.shiftKey || document.querySelector('dialog:modal')) return;
    if(event.key==='F4') {
      if(!inside && !runtime.canEnterCity())return;
    } else if(!(inside && event.key==='Escape' &&
        (event.target===el('flight') || ['preparing','entering'].includes(root.dataset.phase))))return;
    event.preventDefault();
    switchView(!inside);
  },{signal});
  if(embedded) {
    for(const id of ['city-link','city-tab','city-back','city-cancel','dawn-tab']){
      document.getElementById(id).addEventListener('click',event=>{
        if(event.defaultPrevented || event.button!==0 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)return;
        event.preventDefault();
        switchView(id==='city-link'||id==='city-tab');
      },{signal});
    }
  }
  addEventListener('hashchange',route,{signal});
  route();
  store.resume();
  return {switchView,refreshLook:()=>map.refresh(),rescuePending:()=>opening || recoveryWindow?.rescuePending(),transition(data) {
    store.transition(data);
    if(data.event==='switched' || data.event==='rejected') review.hidden=true;
  },destroy() {
    reviewing?.abort();
    review.hidden=delivery.hidden=true;
    controller.abort();running?.abort();store.destroy();map.destroy();residents.destroy();panel.destroy();
    root.hidden=true;
    document.getElementById('desktop-controls').inert=false;
    runtime.cityVisibility(false,false);
    document.querySelector('header').inert=false;
    document.body.classList.remove('in-city');
  }};
}
