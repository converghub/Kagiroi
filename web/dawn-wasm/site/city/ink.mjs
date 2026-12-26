import { loadField } from '../spatial/lighting.mjs';
import { approach as approachDistance, glider, spinner } from '../spatial/motion.mjs';
import { spatialStage } from '../spatial/stage.mjs';
import { surfacePoint, watchDensity } from '../spatial/viewport.mjs';
import { districts } from './ink-atlas.mjs';
import { approachView } from '../spatial/camera.mjs';
import { camera, clamp, markers } from './ink-world.mjs';
import { crane } from './ink-crane.mjs';
import { loadGeometry, viewpoint, sampleTour } from './ink-mesh.mjs';
import { makeRenderer } from './ink-gl.mjs';
import { makeSoftware } from './ink-software.mjs';
import { nativeSource } from './ink-source.mjs';

export { districts, nativeSource };

const { sin, cos, hypot, min, max, PI } = Math;
const districtId = n => Number.isInteger(n) && districts[n] ? n : -1;
export function createFlight(canvas, { onSelect, onRoad, onInvention, initialScene='ink', onScene, onTour, onError, onFailure,motionAllowed=()=>true } = {}) {
  const doc = canvas.ownerDocument;
  let mesh,fallback,loadError,pendingFocus,pendingTour=false;
  const create=device=>makeRenderer(device,mesh);
  let night, loading, inkField, scene='ink', requested=initialScene, revision=0;
  const atNight=()=>scene!=='ink';
  const preference=matchMedia('(prefers-reduced-motion: reduce)');
  const reduced = {get matches(){return preference.matches || !motionAllowed();}};
  const cleanup = new AbortController();
  const options = { signal:cleanup.signal };
  const contacts = new Map(), held = new Set(), spin = spinner(), glide = glider();
  let reach = null, surge = 0;
  const original = { tab:canvas.getAttribute('tabindex'), touch:canvas.style.touchAction, cursor:canvas.style.cursor };
  let state = { counts:[], selected:-1, residents:[], peers:[], recorded:false, adopted:false };
  const flashes = Array(districts.length).fill(-Infinity);
  let reveal=0,resolvePaint;
  const painted=new Promise(resolve=>{resolvePaint=resolve;});
  function markPainted(ok) {
    resolvePaint?.(ok);
    resolvePaint=null;
  }
  function approach(value) {
    if (value===reveal || cleanup.signal.aborted) return;
    reveal=value;
    dirty=true;
    schedule();
  }
  let view, pose, flight = null, tourTime = null, bank = 0;
  let width = 0, height = 0, last = 0, elapsed = 0;
  let touring = false, paused = false, dirty = true, wasMoving = false, hover = -1, request = 0;
  let hit = () => null;
  const stage=spatialStage(canvas,{signal:cleanup.signal,failed,invalidate(){dirty=true;schedule();}});
  if (canvas.tabIndex < 0) canvas.tabIndex = 0;
  canvas.style.touchAction = 'none';
  canvas.style.cursor = 'grab';
  const g=stage.layer;
  function failed(error) {
    if(cleanup.signal.aborted)return;
    destroy();
    if(onFailure) onFailure(error);
    else throw error;
  }
  async function ensureInk() {
    if(!mesh.field && stage.needsLight) {
      inkField??=loadField('ink',cleanup.signal).catch(error=>{inkField=null;throw error;});
      mesh.field=await inkField;
    }
  }
  canvas.dataset.inkRenderer='loading';
  const ready = loadGeometry(cleanup.signal,requested==='ink'&&stage.needsLight).then(async data => {
    if (cleanup.signal.aborted) return false;
    mesh=data;
    pose=mesh.stops[0];
    view=viewpoint(pose,districts[0]);
    canvas.dataset.inkRenderer=stage.backend;
    if(requested!=='ink')await changeScene(requested);
    // If the initial night data was unavailable, prepare the actual ink
    // field before publishing the fallback scene or creating its renderer.
    if(!cleanup.signal.aborted && scene==='ink')await ensureInk();
    if(cleanup.signal.aborted)return false;
    canvas.dataset.inkSource=nativeSource.source;
    canvas.dataset.scene=scene;
    if (pendingTour) tour();
    else if (pendingFocus!==undefined) focus(...pendingFocus);
    dirty=true;
    schedule();
    return true;
  }).catch(error => {
    if (!cleanup.signal.aborted) {
      mesh = null;
      delete canvas.dataset.inkSource;
      loadError='墨の織路を読み込めません。配布ファイルを確認してください。';
      console.warn(loadError,error.message);
      canvas.dataset.inkRenderer='unavailable';
      markPainted(false);
      schedule();
    }
    return false;
  });

  function schedule() {
    if (!request && !paused && !cleanup.signal.aborted && !doc.hidden && width && height)
      request = requestAnimationFrame(frame);
  }
  function resize() {
    const rect = canvas.getBoundingClientRect();
    width = canvas.clientWidth; height = canvas.clientHeight;
    if (!width || !height) {
      if (!paused && !doc.hidden && !canvas.closest('[hidden]')) markPainted(false);
      return;
    }
    try { stage.resize(width,height,rect); } catch(error) { failed(error);return; }
    dirty = true;
    schedule();
  }
  function steer() {
    if(atNight())night.lens.steer();
    spin.stop();
    flight = null;
    tourTime = null;
    dirty = true;
    schedule();
  }
  function present(name) {
    steer();
    scene=name;
    if (atNight()) {
      night.lens.enter(scene);
      canvas.dataset.nightSource=night.source;
    } else {
      delete canvas.dataset.nightSource;
      delete canvas.dataset.nightRenderer;
    }
    canvas.dataset.scene=name;
    hit=()=>null;
    hover=-1;
    dirty=true;
    onScene?.(name);
    schedule();
  }
  async function enter(name,arrive,valid=()=>true) {
    if (!['ink','nexus','corridor'].includes(name) || cleanup.signal.aborted) return false;
    const id=++revision;
    requested=name;
    if(!mesh)return true;
    delete canvas.dataset.entering;
    if (name!=='ink' || (!mesh.field && stage.needsLight)) {
      canvas.dataset.entering=name;
      try {
        if(name==='ink') {
          await ensureInk();
        } else {
          loading??=import('./night.mjs').then(({createNight})=>
            createNight(cleanup.signal,stage.needsLight)).catch(error=>{loading=null;throw error;});
          night=await loading;
          if (id!==revision||cleanup.signal.aborted) return false;
          await night.prepare(name);
        }
      } catch(error) {
        if(id===revision && !cleanup.signal.aborted) {
          delete canvas.dataset.entering;
          requested=scene;
          onScene?.(scene);
          onError?.('選んだ景色のデータを照合できませんでした。');
          dirty=true;
          schedule();
        }
        return false;
      }
      if (id!==revision || cleanup.signal.aborted) return false;
      delete canvas.dataset.entering;
      if(!valid()) {requested=scene;return false;}
    }
    present(name);
    if(id!==revision || cleanup.signal.aborted)return false;
    arrive?.();
    return true;
  }
  function changeScene(name,valid) { return enter(name,undefined,valid); }
  function focus(id,building) {
    if (cleanup.signal.aborted) return;
    id=districtId(id);
    if (!mesh) { pendingFocus=[id,building]; pendingTour=false; return; }
    if(typeof hover==='string')hover=-1;
    const item=building && !state.recorded && state.inventions?.find(v=>v.id===building.id && v.district===id);
    if (atNight() && id<=8) {
      // A later choice in the current world owns the camera, even if an
      // earlier scene request is still fetching its mesh.
      if(canvas.dataset.entering) {
        ++revision;
        requested=scene;
        delete canvas.dataset.entering;
      }
      if(scene==='corridor'&&id>=0) present('nexus');
      night.lens.focus(id,reduced.matches,item && state.landing?.(item,night.network));
      dirty=true;
      schedule();
      return;
    }
    if (atNight() || canvas.dataset.entering) {
      // Only the newest choice may start a flight. present() stops the
      // previous camera, so set our destination after the hand-off.
      void enter('ink',()=>focus(id,building));
      return;
    }
    steer();
    const target = mesh.stops[id+1];
    const destination = item ? state.landing(item,null) : viewpoint(target,districts[id] ?? districts[0]);
    if (reduced.matches) { view = destination; pose=target; }
    else {
      const turn = destination.yaw - view.yaw;
      flight = { from:view, to:destination, turn:Math.atan2(sin(turn),cos(turn)), t:0, target, start:pose };
    }
  }
  // 「全景」 returns to the opening view. Used again there, it pulls out to
  // the ring cities around it.
  function overview() {
    const opening=mesh && !atNight() && !canvas.dataset.entering && viewpoint(mesh.stops[0],districts[0]);
    const now=flight?.to??view;
    const here=opening && stage.backend==='webgl2' && tourTime===null && ['x','y','z','yaw','pitch','distance'].every(k=>Math.abs(now[k]-opening[k])<1e-6);
    if(here) {
      steer();
      const to={...opening,x:5,y:74,z:-46,pitch:.27,distance:width<height?720:500};
      if(reduced.matches)view=to;
      else flight={from:view,to,turn:0,t:0,target:pose,start:pose,seconds:2.8};
      dirty=true;
      schedule();
    } else if(mesh && atNight() && !canvas.dataset.entering) {
      night.lens.overview(reduced.matches);
      dirty=true;
      schedule();
    } else focus(-1);
  }
  function select(id) {
    if(id===-1) {
      if(!state.history) {state.selected=districtId(-1);onSelect?.(state.selected);}
      overview();
      return;
    }
    if(state.history) {
      state.history.cycle();
      return;
    }
    state.selected = districtId(id);
    focus(state.selected);
    onSelect?.(state.selected);
  }
  function tour() {
    if (cleanup.signal.aborted) return;
    if (!mesh) { pendingTour=!pendingTour; return; }
    if(reduced.matches) {
      const end=atNight()?8:districts.length-1;
      select(state.selected>=end?-1:state.selected+1);
      return;
    }
    if (atNight()) {
      night.lens.tour(false);
      dirty=true;
      schedule();
      return;
    }
    if (tourTime !== null) { steer(); return; }
    focus(-1);
    tourTime = 0;
  }
  function zoom(factor) {
    const instant=reduced.matches || stage.backend!=='webgl2' || contacts.size>1;
    steer();
    if(atNight()){night.lens.zoom(factor,instant);return;}
    const goal=clamp((reach??view.distance)*factor,6,1050);
    if(instant)view.distance=goal;
    else reach=goal;
  }
  function step(dt) {
    bank *= Math.exp(-4*dt);
    let hurry=0;
    if (!flight && tourTime===null && (held.size || glide.moving)) {
      const go=glide.step(dt,held,max(12,.52*view.distance),reduced.matches);
      hurry=glide.thrust;
      if(go) {
        const [forward,side,up]=go;
        view.x = clamp(view.x + sin(view.yaw)*forward + cos(view.yaw)*side, -900,900);
        view.z = clamp(view.z - cos(view.yaw)*forward + sin(view.yaw)*side, -960,860);
        view.y = clamp(view.y + up, -40,700);
        bank += clamp(side*.05,-.05,.05);
      }
    } else if (flight) {
      const { from, to, turn } = flight;
      const t = flight.t = min(1,flight.t+dt/(flight.seconds??1.16)), f = t*t*(3-2*t);
      if(Math.abs(to.distance-from.distance)>120)hurry=4*t*(1-t);
      view = {};
      for (const key of Object.keys(from)) view[key] = from[key] + (to[key]-from[key])*f;
      pose = flight.start.map((n,i) => n + (flight.target[i]-n)*f);
      view.yaw = from.yaw + turn*f;
      view.distance += min(16,Math.abs(from.distance-to.distance)*.18)*sin(PI*f);
      bank = clamp((to.x-from.x)*.005 + turn*.25,-.82,.82)*sin(PI*t);
      if (t === 1) { view = to; flight = null; }
    } else if (tourTime !== null) {
      tourTime += dt;
      pose = sampleTour(mesh.tour,tourTime);
      view = viewpoint(pose);
      if (tourTime*20 >= mesh.tour.length-1) tourTime=null;
    }
    if(flight || tourTime!==null)reach=null;
    else if(reach!==null) {
      view.distance=approachDistance(view.distance,reach,dt);
      if(view.distance===reach)reach=null;
    }
    surge+=(hurry-surge)*(1-Math.exp(-dt*5));
    if(surge<.002)surge=0;
    bank = clamp(bank,-1,1);
  }
  function frame(now) {
    request = 0;
    if (paused || doc.hidden || !width || !height) return;
    try { render(now); } catch(error) { failed(error); return; }
    const active=atNight()?Boolean(night?.lens.touring):tourTime!==null;
    if(active!==touring) { touring=active; onTour?.(active); }
  }
  function render(now) {
    if (!mesh || !canvas.dataset.inkSource) {
      const dark=requested!=='ink';
      g.fillStyle=dark?'#03112b':'#efe3cf';g.fillRect(0,0,width,height);
      g.font='500 13px system-ui';
      g.fillStyle=dark?'#8cecff':'#3e2f2a';
      g.fillText(loadError || '街の形状を照合しています…',24,height/2,max(1,width-48));
      return;
    }
    if (stage.backend==='canvas2d' && !dirty && now-last < 1000/35) { schedule(); return; }
    const dt = last ? min(.09,(now-last)/1000) : 0;
    last = now;
    if (!reduced.matches) elapsed += dt;
    else if (flight || tourTime!==null || reach!==null || night?.lens.moving) {
      if(flight){view=flight.to;pose=flight.target;}
      if(reach!==null)view.distance=reach;
      flight=tourTime=reach=null;
      surge=0;glide.stop();spin.stop();
      night?.lens.stop();
      dirty=true;
    }
    const drift=contacts.size?null:spin.step(dt);
    if(drift)turn(...drift);
    if(atNight()) {
      const {lens}=night;
      lens.resize(width,height);
      const playing=lens.moving;
      lens.step(dt,held,reduced.matches);
      const moving=Boolean(playing||held.size||lens.moving||contacts.size||drift);
      const animate=!reduced.matches&&(!state.recorded || state.history)&&stage.backend==='webgl2';
      // Taken before drawing: what is still loading asks for another frame
      // while this one is drawn, and must not be forgotten after it.
      const asked=dirty;
      dirty=false;
      hit=night.draw(stage,mesh,width,height,asked||animate,moving,elapsed,state,hover,flashes,reveal,reduced.matches);
      markPainted(true);
      if(canvas.dataset.inkRenderer!==stage.backend) canvas.dataset.inkRenderer=stage.backend;
      if(canvas.dataset.nightRenderer!==stage.backend) canvas.dataset.nightRenderer=stage.backend;
      if(!reduced.matches || moving) schedule();
      return;
    }
    const moving = Boolean(held.size || flight || tourTime !== null || contacts.size || drift || reach!==null || glide.moving || surge);
    step(dt);
    const eyepiece=approachView(view,reveal);
    const cam = camera({...eyepiece,half:eyepiece.half*(1+.2*surge),aperture:.94*(1+.2*surge),far:3400,
      near:stage.backend==='webgl2'?clamp(view.distance*.0026,.045,1.8):.045},width,height);
    cam.calm=reduced.matches;
    cam.rush=surge;
    const clock=state.recorded?0:elapsed;
    const bird=crane(cam,mesh.folds,pose,clock,bank,tourTime!==null);
    const asked=dirty;
    dirty=false;
    stage.draw({scene,cam,dirty:asked||wasMoving||(!reduced.matches&&!state.recorded&&stage.backend==='webgl2'),moving,steady:!reduced.matches,create,
      paint:render=>render(cam,clock,state.recorded,bird),
      fallback(ctx,cam,fast) {
        fallback??=makeSoftware(mesh);
        fallback(ctx,cam,state.recorded,fast);
      }});
    if(canvas.dataset.inkRenderer!==stage.backend) canvas.dataset.inkRenderer=stage.backend;
    wasMoving=moving;
    if(stage.backend==='canvas2d')bird.fallback(g);
    hit = markers(g,cam,state,elapsed,hover,flashes);
    markPainted(true);
    if (!reduced.matches || moving || wasMoving) schedule();
  }

  function local(e) {
    const rect = canvas.getBoundingClientRect();
    const [x,y]=surfacePoint(e,rect,width,height);
    return {x,y};
  }
  function separation() {
    const [a,b] = contacts.values();
    return b ? max(1,hypot(a.x-b.x,a.y-b.y)) : 1;
  }
  function press(e) {
    if (paused || !mesh || e.button !== 0) return;
    canvas.focus({ preventScroll:true });
    if (e.pointerId!==undefined) canvas.setPointerCapture(e.pointerId);
    const p = local(e);
    contacts.set(e.pointerId,{ ...p, from:p, moved:false });
    if (contacts.size>1) for (const v of contacts.values()) v.moved=true;
    canvas.style.cursor = 'grabbing';
    steer();
  }
  function move(e) {
    if (paused) return;
    const p = local(e), v = contacts.get(e.pointerId);
    if (!v) {
      const under = hit(p.x,p.y);
      canvas.style.cursor = under ? 'pointer' : 'grab';
      const id = under?.invention ?? under?.id ?? -1;
      if (hover !== id) { hover = id; schedule(); }
      return;
    }
    if (hypot(p.x-v.from.x,p.y-v.from.y)>5) v.moved = true;
    const distance = separation(), dx = p.x-v.x, dy = p.y-v.y;
    Object.assign(v,p);
    if (contacts.size > 1) zoom(distance/separation());
    else if (v.moved) {
      steer();
      spin.drag(dx,dy,e.timeStamp);
      turn(dx,dy);
    }
  }
  function turn(dx,dy) {
    if(atNight())night.lens.rotate(dx,dy);
    else {
      view.yaw -= dx * .006;
      view.pitch = clamp(view.pitch+dy*.004,.038,1.17);
      bank = clamp(bank-dx*.043,-1,1);
    }
    dirty=true;
    schedule();
  }
  function release(e) {
    const v = contacts.get(e.pointerId);
    if (!v) return;
    contacts.delete(e.pointerId);
    if(v.moved && !contacts.size && !reduced.matches && stage.backend==='webgl2')spin.release(e.timeStamp);
    canvas.style.cursor = contacts.size ? 'grabbing' : 'grab';
    dirty = true;
    schedule();
    if ((e.type !== 'pointerup' && e.type !== 'mouseup') || paused || v.moved) return;
    const p = local(e);
    if (hypot(p.x-v.from.x,p.y-v.from.y)>5) return;
    const target = hit(p.x,p.y);
    if (state.history) {
      if(target?.pid!==undefined)state.history.select(target.pid);
      return;
    }
    if (target?.invention !== undefined) {
      if (!state.recorded && state.inventions?.some(v=>v.id===target.invention))onInvention?.(target.invention);
    } else if (target?.road !== undefined) {
      if (state.adopted && !state.recorded && state.peers.some(peer => peer.id === target.road))
        onRoad?.(target.road);
    } else if (target) select(target.id);
  }
  canvas.addEventListener('pointerdown',press,options);
  canvas.addEventListener('pointermove',move,options);
  for (const type of ['pointerup','lostpointercapture','pointercancel']) canvas.addEventListener(type,release,options);
  // On Firefox with touch emulation, a real mouse can still emit only
  // MouseEvents. Never treat compatibility clicks from a tap as another
  // contact. Mouse events without a corresponding pointer share this slot.
  canvas.addEventListener('mousedown',e=>{
    if (contacts.size || e.sourceCapabilities?.firesTouchEvents) return;
    if ('PointerEvent' in doc.defaultView && e.mozInputSource!==1) return;
    press(e);
  },options);
  doc.defaultView.addEventListener('mousemove',e=>{
    if (contacts.has(undefined)) move(e);
  },options);
  doc.defaultView.addEventListener('mouseup',release,options);
  doc.defaultView.addEventListener('blur',release,options);
  canvas.addEventListener('pointerleave', () => { hover=-1; schedule(); },options);
  canvas.addEventListener('wheel', e => {
    if (paused || !mesh || e.ctrlKey || e.metaKey) return;
    e.preventDefault();
    zoom(Math.exp(clamp(e.deltaY*(e.deltaMode? .09 : .0017),-.39,.39)));
  },{ ...options, passive:false });
  canvas.addEventListener('keydown', e => {
    if (paused || !mesh || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
    const key = e.key.toLowerCase();
    // Shift opens the throttle for as long as it is held.
    if (key==='shift') { held.add(key); schedule(); return; }
    if (['w','a','s','d','q','e'].includes(key)) { held.add(key); steer(); }
    else if (key === 'arrowright') select((state.selected+1)%districts.length);
    else if (key === 'arrowleft') select(((state.selected<0 ? 0 : state.selected)+districts.length-1)%districts.length);
    else if (['+','=','arrowup'].includes(key)) zoom(.84);
    else if (['-','arrowdown'].includes(key)) zoom(1/.84);
    else if (key === '0' || key === 'home') select(-1);
    else if (key === 'enter') select(state.selected<0?2:state.selected);
    else if (key === ' ' || key === 't') { if (!e.repeat) tour(); }
    else return;
    e.preventDefault();
    e.stopPropagation();
  },options);
  canvas.addEventListener('keyup', e => held.delete(e.key.toLowerCase()),options);
  canvas.addEventListener('blur', () => held.clear(),options);

  function update(next) {
    if (cleanup.signal.aborted) return;
    const before = state;
    state = { ...state, ...next };
    if(before.history!==state.history) {
      hit=()=>null;
      hover=-1;
      if(before.history && !state.history)g.clearRect(0,0,width,height);
    }
    state.selected = districtId(state.selected);
    state.counts = Array.from(state.counts ?? []).slice(0,districts.length);
    if (state.recorded || before.recorded) flashes.fill(-Infinity);
    else for (const {id} of districts) {
      if (state.counts[id] > (before.counts[id] ?? 0) && elapsed-flashes[id] >= .73)
        flashes[id] = elapsed;
    }
    if (state.recorded !== before.recorded) dirty = true;
    schedule();
  }
  function visibility() {
    if (paused || doc.hidden) {
      held.clear(); contacts.clear();
      hover = -1;
      canvas.style.cursor = 'grab';
      cancelAnimationFrame(request);
      request = last = 0;
    } else resize();
  }
  function pause(value) {
    if (cleanup.signal.aborted || paused === Boolean(value)) return;
    paused = Boolean(value);
    visibility();
  }
  function destroy() {
    if (cleanup.signal.aborted) return;
    pause(true);
    cleanup.abort();
    markPainted(false);
    observer.disconnect();
    delete canvas.dataset.inkRenderer;
    delete canvas.dataset.inkSource;
    for (const key of ['nightSource','nightRenderer','scene','entering']) delete canvas.dataset[key];
    if (original.tab === null) canvas.removeAttribute('tabindex');
    else canvas.setAttribute('tabindex',original.tab);
    canvas.style.touchAction = original.touch;
    canvas.style.cursor = original.cursor;
  }
  const observer = new ResizeObserver(resize);
  observer.observe(canvas);
  // Crossing between 1920 at 1x and 3840 at 2x can leave the canvas's
  // logical size unchanged while its backing store must double.
  observer.observe(doc.documentElement);
  watchDensity(doc.defaultView,resize,cleanup.signal);
  doc.addEventListener('visibilitychange',visibility,options);
  preference.addEventListener('change',schedule,options);
  resize();
  return { focus, overview, tour, zoom, update, pause, destroy, ready, painted, approach, changeScene, get scene(){return scene;} };
}
