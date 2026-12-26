import { createFlight, districts } from './ink.mjs';
import { parseTrace, maxTraceBytes } from './ink-trace.mjs';
import { el } from './shell.mjs';
import { mountHistory } from './history-view.mjs';
import { displayChanges } from './ink-world.mjs';
import { inventions, landing, paintLandmarks } from './landmarks.mjs';

export function mountMap(runtime,model,residents,select,visit,status,reveal,failed) {
  const picker=el('place');
  picker.add(new Option('28の街区','-1'));
  for (const site of districts) picker.add(new Option(site.name,String(site.id)));
  const group=document.createElement('optgroup');
  group.label='発明の建物に降りる';
  let buildings=[], directory=[], catalogue, landed=null;
  const visibleBuildings=()=>model.recorded || model.visiting || model.past ? []:inventions(model.inventions);
  function syncBuildings() {
    buildings=visibleBuildings();
    const all=buildings.length?model.destinations:null;
    if(catalogue!==all) {
      catalogue=all;
      directory=all?.flatMap(item=>inventions([item]))??[];
      group.replaceChildren(...directory.map(v=>new Option(v.title,'invention-'+v.id)));
      if(directory.length) {
        picker.append(group);
        canvas.setAttribute('aria-description','PageDown と PageUp で発明の建物に降り、採用履歴を開きます。');
      } else {
        group.remove();
        canvas.removeAttribute('aria-description');
      }
    }
    if(!buildings.some(item=>item.id===landed && item.district===model.selected))landed=null;
  }
  picker.onchange=()=>{
    const value=picker.value;
    if(value.startsWith('invention-'))land(value.slice(10));
    else focus(Number(value));
  };
  const places={nexus:'電脳中枢',corridor:'記憶の回廊',ink:'墨の織路'};
  const start=new URLSearchParams(location.search).get('flight');
  const initialScene=Object.hasOwn(places,start)?start:'nexus';
  const canvas=el('flight'),root=el('root'),wide=el('wide'),controls=el('worlds');
  let flight, interval, paused=false, current=initialScene,serial=0;
  const history=mountHistory({
    available:()=>Boolean(flight && !paused && !root.hidden),
    motionAllowed:runtime.motionAllowed,
    onTheater:active=>flight?.pause(active || paused || root.hidden),
    hideMenu:()=>menu(false),refresh,
    async prepare(valid) {
      const target=flight;
      if(!target || !await target.ready || !valid() || target!==flight)return false;
      if((target.scene!=='nexus' || canvas.dataset.entering) && !await target.changeScene('nexus',valid))return false;
      if(!valid() || target!==flight)return false;
      target.focus(-1);
      return true;
    }
  });
  function scene(name) {
    current=name;
    el('map').dataset.world=name;
    for(const button of controls.children)button.setAttribute('aria-pressed',String(button.dataset.scene===name));
    refresh();
  }
  function expand(active) {
    root.classList.toggle('city-wide',active);
    wide.setAttribute('aria-pressed',String(active));
    wide.textContent=active?'元の広さ':'全画面';
    el('menu').setAttribute('aria-expanded',String(!active && root.hasAttribute('data-panel')));
    runtime.cityVisibility(document.body.classList.contains('in-city'),active);
  }
  function menu(active) {
    if(active)history.close();
    if(active && root.classList.contains('city-wide'))expand(false);
    root.toggleAttribute('data-panel',active);
    el('menu').setAttribute('aria-expanded',String(active));
  }
  el('menu').onclick=()=>{
    menu(el('menu').getAttribute('aria-expanded')!=='true');
    if(!root.hasAttribute('data-panel'))canvas.focus({preventScroll:true});
  };
  function dismiss() {
    menu(false);
    canvas.focus({preventScroll:true});
  }
  el('side-close').onclick=dismiss;
  el('side').onkeydown=event=>{
    if(event.key!=='Escape' || event.defaultPrevented || event.isComposing || event.target.matches('input,textarea,select'))return;
    event.preventDefault();event.stopPropagation();
    dismiss();
  };
  wide.onclick=()=>{
    expand(!root.classList.contains('city-wide'));
    canvas.focus({preventScroll:true});
  };
  el('zoom').onclick=event=>{
    const button=event.target.closest('button');
    if(!button || !flight || paused)return;
    flight.zoom(button.value==='in' ? .84 : 1/.84);
    canvas.focus({preventScroll:true});
  };
  canvas.onkeydown=event=>{
    if(event.altKey || event.metaKey || event.ctrlKey || event.isComposing || event.repeat)return;
    if(!paused && /^[123]$/.test(event.key)) {
      event.preventDefault();event.stopPropagation();
      controls.children[Number(event.key)-1].click();
    } else if(!paused && directory.length && (event.key==='PageDown'||event.key==='PageUp')) {
      const next=event.key==='PageDown';
      const index=directory.findIndex(item=>item.id===landed);
      const start=index<0 && !next?0:index;
      event.preventDefault();event.stopPropagation();
      land(directory[(start+(next?1:-1)+directory.length)%directory.length].id);
    } else if(event.key.toLowerCase()==='h' || (event.key==='Escape' && root.classList.contains('city-wide'))) {
      event.preventDefault();event.stopPropagation();
      wide.click();
    }
  };
  controls.onclick=async event=>{
    const name=event.target.closest('button')?.dataset.scene;
    if(!flight || !Object.hasOwn(places,name))return;
    history.close();
    const id=++serial;
    const indicator=el('boarding');
    indicator.textContent=places[name]+'を開いています…';
    indicator.hidden=false;
    try {
      if(await flight.changeScene(name) && serial===id) focus(-1);
    } finally {if(serial===id) indicator.hidden=true;}
  };
  scene(initialScene);
  function land(id) {
    if(!flight || root.hidden || model.recorded || model.visiting || model.past ||
       !directory.some(entry=>entry.id===id) || !reveal(id)) return;
    const item=visibleBuildings().find(entry=>entry.id===id);
    if(!item)return;
    if(root.classList.contains('city-wide'))expand(false);
    menu(true);
    landed=item.id;
    select(item.district);
    refresh();
    flight.focus(item.district,item);
  }
  function overview() {
    if(history.layer) {flight?.focus(-1);return;}
    if(model.selected!==-1 || landed) {focus(-1);return;}
    flight?.overview();
  }
  function focus(id) {
    if(history.layer && id===-1) { flight?.focus(-1);return; }
    history.close();
    landed=null;
    flight?.focus(id);
    select(id);
  }
  function refresh() {
    if (!flight) return;
    if (root.hidden) { flight.update({history:null});return; }
    if(history.layer) {
      flight.update({history:history.layer,selected:-1,recorded:true,counts:[],residents:[],peers:[],
        adopted:false,changes:[],inventions:[],landed:null});
      el('name').textContent='保存履歴　'+history.name;
      return;
    }
    const {selected,atlas,recorded,visiting}=model;
    const place=districts[selected];
    const snapshot=runtime.observed.snapshot();
    const counts=visiting?districts.map(d=>d.id===2?visiting.trial.samples:0):recorded?.counts ?? snapshot.counts;
    const sum=counts.reduce((s,n)=>s+n,0);
    const roster=residents.roster();
    const tasks=workshopRoles();
    const members=tasks.length?[...roster,...tasks]:roster;
    const peers=atlas?.peers ?? [];
    const historic=Boolean(recorded || visiting);
    const changes=historic?[]:displayChanges(atlas);
    syncBuildings();
    flight.update({history:null,counts,selected,residents:members,peers,changes,adopted:Boolean(atlas?.active),recorded:historic,
      inventions:buildings,landed,paintLandmarks,landing});
    picker.value=landed?'invention-'+landed:String(selected);
    el('mode').textContent=visiting?'訪問先の記録':recorded?'保存記録':runtime.recovery?'復旧起動':
      runtime.writable()?'この端末で稼働中':'読み取り専用';
    el('mode').classList.toggle('city-offline',historic || !runtime.writable());
    el('name').textContent=visiting?.name ?? (recorded?'記憶の航路':atlas?.name ?? '私の街');
    el('role').textContent=place?.role ?? places[current];
    el('activity').textContent=visiting?(selected===2 || !place?visiting.trial.samples+' 操作・保存記録':'公開記録なし'):
      (place?counts[selected]:sum).toLocaleString('ja-JP')+' 回・'+(recorded?'街区の記録':'Web版での観測');
    if (selected===2 && changes.length) {
      const last=changes[0];
      const summary=event=>event.status+' ・ 採用時の比較　'+event.before.toFixed(2)+' → '+event.after.toFixed(2)+' ms';
      const activity=el('activity');
      const status=last.status==='採用'?'採用中':last.status==='撤回'?'撤回済み':'過去の版';
      activity.title=[activity.textContent,...changes.map(summary)].join('\n');
      activity.textContent=status+'　'+last.before.toFixed(2)+' → '+last.after.toFixed(2)+' ms';
    } else el('activity').removeAttribute('title');
    el('source').textContent=landed?'発明を読む':historic?'今の街へ':'記録を開く';
    if (landed) {
      const item=buildings.find(b=>b.id===landed);
      el('role').textContent=item.title;
      el('activity').textContent=item.kind==='cad'?'この端末の道具':
        item.kind==='compiler'?'この端末で継承中のコード':'実ゲストの保存記録';
      el('activity').removeAttribute('title');
    }
    el('collaborators').textContent=historic?'保存記録を閲覧中':
      '住人 '+roster.length+' 人　'+(tasks.length?'工房 '+tasks.length+' 役　':'')+'光の道 '+peers.length+' 本';
  }
  function workshopRoles() {
    return model.recorded || model.visiting || model.past ? [] : runtime.calculations?.trades() ?? [];
  }
  function display(visible) {
    if(!visible || paused)history.close();
    if (!flight && visible) {
      flight=createFlight(canvas,{onSelect:id=>{landed=null;select(id);},onRoad:visit,onInvention:land,
        initialScene,onScene:scene,onTour:active=>el('tour').setAttribute('aria-pressed',String(active)),onError:m=>status(m,true),motionAllowed:runtime.motionAllowed,
        onFailure:error=>{flight=null;history.close();failed(error);}});
      const first=flight;
      first.ready.then(ok=>{
        if (!ok && first===flight) status('街の形状を照合できません。配布を読み直してください。',true);
      });
    }
    clearInterval(interval);
    flight?.pause(paused || !visible || history.presenting);
    if(!visible)expand(false);
    if (visible && !paused) {
      refresh();
      interval=setInterval(refresh,1000);
    }
  }
  async function archive(file) {
    history.close();
    if (!file || file.size>maxTraceBytes) throw Error('16 MiB 以内の .ink または .klog を選んでください。');
    model.recorded=parseTrace(new Uint8Array(await file.arrayBuffer()));
    model.visiting=null;
    await flight?.changeScene('ink');
    focus(-1);
  }
  return {display,focus,overview,land,refresh,archive,menu,loadHistory:history.load,closeHistory:history.close,
    painted:()=>flight.painted,approach:value=>flight?.approach(value),
    ready:async()=>Boolean(await flight?.ready),
    atBuilding:()=>landed && visibleBuildings().find(item=>item.id===landed && item.district===model.selected),
    tour() { if(!history.layer)landed=null; refresh(); return flight?.tour(); },
    pause(value) {paused=value; display(!el('root').hidden);},
    destroy() {
      history.destroy();
      clearInterval(interval);
      picker.onchange=wide.onclick=canvas.onkeydown=controls.onclick=el('menu').onclick=el('zoom').onclick=null;
      el('side-close').onclick=el('side').onkeydown=null;
      if(buildings.length) {
        group.remove();
        canvas.removeAttribute('aria-description');
      }
      flight?.destroy();flight=null;
    }};
}
