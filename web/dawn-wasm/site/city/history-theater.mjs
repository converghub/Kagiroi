import { eventName, eventStory, plainName } from './history.mjs';

// Called only with the selected parseHistory row. Copy the same full-size
// towers as skyline, including every recorded fault target and the selection.
// Neither a file reference, a checkpoint key nor the other rows go any further.
export function theaterSelection(row,selected,event,sites) {
  const ids=new Set(sites.filter(s=>!s.small).map(s=>s.id));
  const groups=row.groups.filter(([id])=>ids.has(id));
  if(!ids.has(selected) || groups.length!==ids.size || groups.length>10 ||
     (event===null ? row.events.length : !row.events.includes(event) ||
       !event.tasks.every(id=>ids.has(id))))throw Error('保存履歴の選択が一致しません。');
  return {
    number:row.number,total:row.groups.length,selected,
    groups:groups.map(([id,n,ticks])=>({group:[id,n,ticks],active:row.active.includes(id)})),
    kind:event?.kind??'still',tasks:event?[...event.tasks]:[],ns:event?.ns??null
  };
}

const duration=22;
const clamp=(v,lo,hi)=>Math.max(lo,Math.min(hi,v));
const home=()=>({yaw:.31,tilt:.53,zoom:1});
const stamp=t=>'0:'+String(Math.floor(t)).padStart(2,'0');
// The film's own turns, in seconds: when the towers start to come apart,
// when they start to rise again, and when they stand.
const turns=[0,4.6,8.6,16.5,duration];
const chapters={
  city:[['ふだん','街は動いています'],['停止','対象の塔がほどけ、街から消えます'],
    ['組み直し','保存した記録から、同じ塔を組み直しています'],['復帰','保存した時点の街に戻りました']],
  watch:[['ふだん','中央の光の輪が、街を見守る監督者です'],['離れる','監督者の輪が開きます。街は動いたままです'],
    ['つなぐ','輪がもう一度つながっていきます'],['復帰','監督者が戻り、見守りを続けます']]
};

// A top-level modal keeps the existing map, desktop and Linux input handlers
// out of this view. The only interaction with the host is the return callback.
export function openHistoryTheater(selection,motionAllowed,leave) {
  const dialog=document.createElement('dialog');
  dialog.id='city-theater';
  dialog.setAttribute('aria-label','保存履歴の立体再生');
  dialog.innerHTML=`
    <img id="city-theater-clouds" alt="" hidden>
    <canvas id="city-theater-depth" aria-hidden="true" hidden></canvas>
    <canvas id="city-theater-surface" tabindex="0" autofocus
      aria-label="保存時の街。ドラッグか矢印で旋回、ホイールかプラスとマイナスで拡大縮小、スペースで再生と停止"></canvas>
    <div class="city-theater-title">
      <span id="city-theater-generation"></span>
      <strong id="city-theater-event"></strong>
      <span id="city-theater-group"></span>
    </div>
    <button type="button" id="city-theater-back" aria-keyshortcuts="Escape F4">履歴へ戻る</button>
    <div id="city-theater-status" role="status">街を描いています…</div>
    <div id="city-theater-controls" hidden>
      <p id="city-theater-scene" role="status"></p>
      <div id="city-theater-chapters" role="group" aria-label="場面"></div>
      <div>
        <button type="button" id="city-theater-play" aria-keyshortcuts="Space">再生</button>
        <input id="city-theater-time" type="range" min="0" max="22000" step="1" value="0" aria-label="演出の時刻">
        <span id="city-theater-elapsed"></span>
        <button type="button" id="city-theater-view">自由視点</button>
      </div>
      <span id="city-theater-hint"></span>
    </div>`;
  const get=id=>dialog.querySelector('#city-theater-'+id);
  const surface=get('surface'),depth=get('depth'),clouds=get('clouds'),status=get('status');
  const controls=get('controls'),play=get('play'),slider=get('time'),view=get('view');
  const elapsed=get('elapsed'),hint=get('hint'),group=get('group'),telling=get('scene');
  const life=new AbortController(),reduced=matchMedia('(prefers-reduced-motion: reduce)');
  const listen=(node,type,fn,options={})=>node.addEventListener(type,fn,{signal:life.signal,...options});
  const moving=()=>!reduced.matches && motionAllowed();
  const observer=new ResizeObserver(request);
  const pointers=new Map(),aim=home();
  const recorded=selection.kind!=='still';
  let scene=null,shot=null,model=null,frame=null,last=null,time=0,rolling=false;
  let film=recorded,deep=false,tap=null,summary='';
  get('generation').textContent='保存履歴　 第'+selection.number+'世代';
  get('event').textContent=recorded?eventStory(selection).title:'復旧の記録なし';
  if(recorded)get('event').title=eventName(selection)+'　'+selection.ns+' ns';
  play.hidden=slider.hidden=elapsed.hidden=!recorded;
  const story=recorded?chapters[selection.kind==='worker'||selection.kind==='attached'?'watch':'city']:[];
  const strip=get('chapters');
  strip.hidden=telling.hidden=!recorded;
  strip.style.gridTemplateColumns=turns.slice(1).map((end,i)=>(end-turns[i])+'fr').join(' ');
  strip.append(...story.map(([name],i)=>{
    const part=document.createElement('button');
    part.type='button';
    part.textContent=name;
    // Land inside the scene, where its sentence is already true.
    part.onclick=()=>seek(i===3?duration:turns[i]+(i?1.4:0));
    return part;
  }));
  function setScene() {
    const now=story.findLastIndex((_,i)=>time>=turns[i]);
    if(now<0 || strip.dataset.now===String(now))return;
    strip.dataset.now=String(now);
    telling.textContent=story[now][1];
    Array.from(strip.children).forEach((part,i)=>part.setAttribute('aria-current',String(i===now)));
  }

  function stop() {
    if(frame!==null)cancelAnimationFrame(frame);
    frame=last=null;
  }
  function close() {
    if(life.signal.aborted)return;
    life.abort();
    stop();
    observer.disconnect();
    pointers.clear();
    scene=shot=model=selection=null;
    if(dialog.open)dialog.close();
    dialog.remove();
    // Release this modal's context only. The paused map keeps its own.
    try {
      if(depth.dataset.renderer==='webgl2')
        depth.getContext('webgl2')?.getExtension('WEBGL_lose_context')?.loseContext();
    } finally {
      dialog.replaceChildren();
      leave();
      leave=null;
    }
  }
  function failed() {
    if(life.signal.aborted)return;
    stop();
    scene=shot=model=selection=null;
    depth.hidden=surface.hidden=controls.hidden=true;
    status.textContent='立体再生を準備できません。履歴に戻ってください。';
    status.hidden=false;
    get('back').focus({preventScroll:true});
  }
  function request() {
    if(scene && dialog.open && !document.hidden && frame===null)frame=requestAnimationFrame(draw);
  }
  function caption() {
    if(!scene)return;
    const next=[deep,film,rolling,time===duration,moving(),model.selected].join('/');
    if(next===summary)return;
    summary=next;
    const simple=deep?'':'簡易描画　';
    hint.textContent=simple+(recorded?'光と動きは演出です。所要時間は記録の値です　':'')+
      (recorded&&!moving()?'静止表示 ・ 時刻を選択':film?'ドラッグで自由視点へ':'ドラッグで旋回 ・ ホイールでズーム');
    play.disabled=!moving();
    play.textContent=rolling?'停止':time===duration?'再演':'再生';
    play.setAttribute('aria-label',rolling?'一時停止':time===duration?'最初から再生':'再生');
    view.textContent=deep&&recorded?(film?'自由視点':'映像に戻る'):'視点を戻す';
    const item=model.towers.find(t=>t.id===model.selected);
    group.textContent=item.label+'　'+(film?'':'CPU '+item.ticks.toLocaleString('ja-JP')+' ms　')+
      model.towers.length+(model.towers.length===selection.total?'':' / '+selection.total)+' 棟を表示';
  }
  function draw(now) {
    frame=null;
    if(!scene || !dialog.open || document.hidden)return;
    if(rolling && !moving()) {rolling=false;caption();}
    if(rolling && last!==null)time=Math.min(duration,time+Math.max(0,now-last)/1000);
    last=now;
    if(time===duration && rolling){rolling=false;caption();}
    const pose=shot(time);
    try {
      scene.draw(model,{...aim,shot:film?pose:null},time,recorded?pose.progress:1);
    } catch {failed();return;}
    if(!depth.dataset.renderer)return;
    const ready=depth.dataset.renderer==='webgl2';
    if(controls.hidden || deep!==ready) {
      // First compilation can take several frames on a cold GPU. Start
      // measuring playback only after the opening picture is available.
      last=null;
      deep=ready;
      if(!deep)film=false;
      status.hidden=true;
      controls.hidden=false;
      caption();
    }
    slider.value=String(Math.round(time*1000));
    slider.style.setProperty('--at',time/duration*100+'%');
    setScene();
    const label=stamp(time)+' / '+stamp(duration);
    if(elapsed.textContent!==label) {
      elapsed.textContent=label;
      slider.setAttribute('aria-valuetext',label);
    }
    if(rolling)request();
  }
  function pause() {rolling=false;last=null;caption();request();}
  function toggle() {
    if(!scene || !recorded || !moving())return;
    if(rolling)return pause();
    if(time===duration)time=0;
    rolling=true;
    last=null;
    caption();request();
  }
  function seek(t) {
    if(!scene || !recorded || !Number.isFinite(t))return;
    time=clamp(t,0,duration);
    pause();
  }
  function steer(x,y,scale=1) {
    if(film) {
      const pose=shot(time);
      aim.yaw=pose.yaw;
      aim.tilt=pose.tilt+.21;
      film=false;
    }
    aim.yaw-=x*.006;
    aim.tilt=clamp(aim.tilt+y*.004,.17,1.12);
    aim.zoom=clamp(aim.zoom*scale,.64,1.75);
    pause();
  }
  listen(get('back'),'click',close);
  listen(dialog,'close',close);
  listen(dialog,'cancel',e=>{e.preventDefault();close();});
  listen(dialog,'keydown',e=>{
    e.stopPropagation();
    if(e.isComposing || e.altKey || e.ctrlKey || e.metaKey)return;
    if(e.key==='Escape' || e.key==='F4') {
      e.preventDefault();if(!e.repeat)close();return;
    }
    if(!scene)return;
    if(e.target===slider && /^Arrow(Left|Right|Down|Up)$/.test(e.key)) {
      e.preventDefault();
      const dir=e.key==='ArrowLeft'||e.key==='ArrowDown'?-1:1;
      seek(time+dir*(e.shiftKey?1/60:1));return;
    }
    if(e.target!==surface)return;
    if(e.key===' '){if(!e.repeat)toggle();}
    else if(e.key==='Home'){Object.assign(aim,home());film=false;pause();}
    else if(['+','=','-'].includes(e.key))steer(0,0,e.key==='-'?1/1.13:1.13);
    else if(/^Arrow(Left|Right|Down|Up)$/.test(e.key)) {
      const dir=e.key==='ArrowLeft'||e.key==='ArrowDown'?-1:1;
      if(film)seek(time+dir*(e.shiftKey?1/60:1));
      else if(e.key==='ArrowLeft'||e.key==='ArrowRight')steer(23*dir,0);
      else steer(0,25*dir);
    } else return;
    e.preventDefault();
  });
  listen(play,'click',toggle);
  listen(slider,'input',()=>seek(slider.valueAsNumber/1000));
  listen(view,'click',()=>{
    if(deep && recorded)film=!film;
    else Object.assign(aim,home());
    pause();
    surface.focus({preventScroll:true});
  });
  listen(surface,'wheel',e=>{
    if(!scene || e.ctrlKey || e.metaKey)return;
    e.preventDefault();
    steer(0,0,Math.exp(-.0018*e.deltaY*(e.deltaMode?16:1)));
  },{passive:false});
  const point=e=>({x:e.clientX,y:e.clientY});
  function gap() {
    const [a,b]=pointers.values();
    return Math.max(2,Math.hypot(a.x-b.x,a.y-b.y));
  }
  listen(surface,'pointerdown',e=>{
    if(!scene || e.button!==0 || pointers.size>=2)return;
    surface.setPointerCapture(e.pointerId);
    pointers.set(e.pointerId,point(e));
    tap=!film && pointers.size===1?point(e):null;
  });
  listen(surface,'pointermove',e=>{
    const previous=pointers.get(e.pointerId);
    if(!previous || !scene)return;
    if(tap && Math.hypot(e.clientX-tap.x,e.clientY-tap.y)<4)return;
    tap=null;
    const before=pointers.size===2?gap():0;
    pointers.set(e.pointerId,point(e));
    if(before)steer(0,0,gap()/before);
    else steer(e.clientX-previous.x,e.clientY-previous.y);
  });
  listen(surface,'pointerup',e=>{
    if(!pointers.delete(e.pointerId) || !tap || !scene)return;
    const bounds=surface.getBoundingClientRect();
    const id=scene.pick(e.clientX-bounds.left,e.clientY-bounds.top);
    tap=null;
    if(id!==undefined) {model.selected=id;caption();request();}
  });
  for(const type of ['lostpointercapture','pointercancel'])
    listen(surface,type,e=>{pointers.delete(e.pointerId);tap=null;});
  listen(document,'visibilitychange',()=>{
    pointers.clear();stop();pause();
  });
  listen(reduced,'change',pause);
  document.body.append(dialog);
  try {dialog.showModal();} catch(error) {dialog.remove();life.abort();throw error;}
  async function prepare() {
    // Both assets are siblings pinned by this boot's assets.json. No source
    // URL is built from the selected history. Decode before the first frame.
    clouds.src=new URL('./history-clouds.webp',import.meta.url).href;
    const [module]=await Promise.all([import('./history-projection.mjs'),clouds.decode()]);
    if(life.signal.aborted || !dialog.open)return;
    const engine=module.historyProjection({
      getElementById:id=>({depth,sky:dialog,cumulus:clouds})[id],
      createElement:name=>document.createElement(name)
    });
    const towers=selection.groups.map(({group,active})=>engine.cityGroup(group,active,plainName(group[0],active)));
    model={towers,selected:selection.selected,tasks:selection.tasks,kind:selection.kind};
    scene=engine.cityScene(surface,request);
    shot=engine.cityShot;
    rolling=recorded && moving() && !document.hidden;
    observer.observe(surface);
    request();
  }
  prepare().catch(failed);
  return {close};
}
