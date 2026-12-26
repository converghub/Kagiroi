// Keep the live desktop underneath until the scene has actually drawn. The
// same playhead drives forward travel and reversal, including during loading.
export function spatialTransition({desktop,space,scene,signal,ownership,focus,motionAllowed,failed}) {
  const doc=space.ownerDocument;
  const reduced=doc.defaultView.matchMedia('(prefers-reduced-motion: reduce)');
  let open=false,position=0,request=0,revision=0,waiting=false;
  const instant=()=>reduced.matches || !motionAllowed() || doc.hidden;
  function show(t) {
    // CSS serializes a value within half a millionth of 1 as fully opaque.
    // Use the same endpoints for the camera and the two desktop layers.
    const k=Math.round(t*t*(3-2*t)*1e6)/1e6;
    space.style.opacity=k===1?'':String(k);
    // Only the work area travels. The surrounding controls stay registered
    // to DisplayOS pixels, including when direction changes mid-frame.
    space.style.willChange=k===0||k===1?'':'opacity';
    scene.approach(1-k);
  }
  function settle() {
    cancelAnimationFrame(request);
    request=0;
    waiting=false;
    position=Number(open);
    show(position);
    space.hidden=!open;
    space.inert=!open;
    desktop.inert=false;
    space.dataset.phase=open?'space':'desktop';
    if(!open) scene.display(false);
    focus(open);
  }
  function travel() {
    if(instant() || position===Number(open)) return settle();
    space.dataset.phase=open?'entering':'leaving';
    const from=position,sign=open?1:-1,start=performance.now();
    const step=now=>{
      position=Math.max(0,Math.min(1,from+sign*Math.max(0,now-start)/480));
      if(position===Number(open)) return settle();
      show(position);
      request=requestAnimationFrame(step);
    };
    request=requestAnimationFrame(step);
  }
  function change(on,animate=true) {
    if(open===on) return true;
    open=on;
    const id=++revision;
    cancelAnimationFrame(request);
    request=0;
    desktop.inert=space.inert=true;
    space.hidden=false;
    ownership(on);
    waiting=false;
    if(on) {
      try { scene.display(true); }
      catch(error) { recover(error);return false; }
    }
    if(!animate || instant()) {settle();return true;}
    show(position);
    if(!on || position>0) {travel();return true;}
    space.dataset.phase='preparing';
    waiting=true;
    scene.painted().then(ok=>{
      if(signal.aborted || id!==revision || !waiting) return;
      waiting=false;
      if(ok) travel();
      else settle(); // The scene owns the error and the route back to Dawn.
    },error=>{if(!signal.aborted && id===revision) recover(error);});
    return true;
  }
  function recover(error) {
    if(signal.aborted) return;
    ++revision;
    open=false;
    ownership(false);
    settle();
    failed(error);
  }
  function skip() {
    if(instant() && (request || waiting)) settle();
  }
  reduced.addEventListener('change',skip,{signal});
  doc.addEventListener('visibilitychange',skip,{signal});
  signal.addEventListener('abort',()=>{
    cancelAnimationFrame(request);
    space.style.willChange=space.style.opacity='';
    desktop.inert=false;
    space.hidden=true;
    space.inert=false;
    delete space.dataset.phase;
  },{once:true});
  return {change,recover};
}
