import { sceneDevice } from './device.mjs';
import { surfaceSize, uhdPixels } from './viewport.mjs';
import { governor, steps } from './pace.mjs';

// What this device settled on carries over to the next visit of the city.
let settled=0;

// The browser composites the actual depth-buffered scene and an independent
// transparent annotation / input plane. A stationary camera needs no blit.
// A scene supplies a device-specific factory and a Canvas 2D reference draw.
export function spatialStage(overlay,{signal,invalidate,failed}) {
  const layer=overlay.getContext('2d',{alpha:true});
  if(!layer) throw Error('表示面を開始できません。');
  const doc=overlay.ownerDocument;
  function surface() {
    const canvas=doc.createElement('canvas');
    canvas.className='dawn-spatial-world';
    canvas.setAttribute('aria-hidden','true');
    canvas.style.pointerEvents='none';
    canvas.style.zIndex='-1';
    return canvas;
  }
  const gpu=surface(), renderers=new Map();
  let device,cpu,reference,current,last;
  let w=0,h=0,cssWidth=0,cssHeight=0,restoring=false;
  function attach(canvas) {
    if (current===canvas) return;
    if (current) {
      current.replaceWith(canvas);
      current.width=current.height=1;
    }
    else overlay.after(canvas);
    current=canvas;
    last=null;
  }
  function software() {
    device?.close();
    device=null;
    renderers.clear();
    cpu??=surface();
    reference??=cpu.getContext('2d',{alpha:false});
    if (!reference) throw Error('予備の表示面を開始できません。');
    attach(cpu);
  }
  function connect() {
    try {
      device=sceneDevice(gpu);
    } catch (e) { console.warn(e.message); }
    if(device) {device.invalidate=invalidate;attach(gpu);}
    else software();
  }
  gpu.addEventListener('webglcontextlost',event=>{
    event.preventDefault();
    restoring=true;
    try { software();invalidate(); } catch(error) { failed(error); }
  },{signal});
  gpu.addEventListener('webglcontextrestored',()=>{
    restoring=false;
    try { connect();invalidate(); } catch(error) { failed(error); }
  },{signal});
  signal.addEventListener('abort',()=>{
    device?.close();
    renderers.clear();
    current?.remove();
    for(const canvas of [gpu,cpu]) if(canvas) canvas.width=canvas.height=0;
  },{once:true});
  connect();
  // Where nothing moves there is nothing to time, and the first picture
  // would be the slowest of all. Start such a device at the light end.
  if(device?.software) settled=steps.length-1;
  const pace=governor(settled);

  function size(canvas,limit,max) {
    const [width,height]=surfaceSize(cssWidth,cssHeight,doc.defaultView.devicePixelRatio,limit,max);
    if(canvas.width===width && canvas.height===height) return false;
    canvas.width=width;
    canvas.height=height;
    return true;
  }
  // Labels and input use the camera's logical units. Size both backing
  // stores from the displayed rectangle so 2x UI retains full resolution.
  function resize(width,height,rect={width,height}) {
    if (!width || !height) return;
    w=width;h=height;
    cssWidth=rect.width;cssHeight=rect.height;
    size(overlay,uhdPixels);
    layer.setTransform(overlay.width/w,0,0,overlay.height/h,0,0);
    last=null;
  }
  // `steady` marks frames that follow each other without a pause: only those
  // say anything about the speed of the device.
  function draw({scene,cam,dirty,moving,steady,create,paint,fallback}) {
    if (last!==scene || dirty || moving) {
      if(device) {
        try {
          if(steady) settled=pace(performance.now());
          const {scale,share}=steps[pace.level];
          const full=surfaceSize(cssWidth,cssHeight,doc.defaultView.devicePixelRatio,uhdPixels,device.limit);
          const resized=size(gpu,full[0]*full[1]*scale*scale,device.limit);
          device.share=share;
          const first=!renderers.has(create);
          if(first) renderers.set(create,create(device));
          paint(renderers.get(create));
          // Check new storage, uploads and programs at the point of change.
          // Avoid a client/driver round trip on every flight frame.
          if((first||resized||last!==scene) && device.gl.getError()!==device.gl.NO_ERROR)
            throw Error('3D データを転送できません。');
        } catch(e) {
          console.warn('3D 表示を CPU で続けます。',e.message);
          software();
        }
      }
      if(!device) {
        size(cpu,moving?630_000:2_400_000);
        reference.setTransform(cpu.width/w,0,0,cpu.height/h,0,0);
        fallback(reference,cam,moving);
      }
      // The reference painter can use fewer samples in motion. Redraw at
      // rest, including when the final input was a pointer cancellation.
      last=!device && moving?null:scene;
    }
    layer.clearRect(0,0,w,h);
    return layer;
  }
  return {resize,draw,layer,
    // A scene chosen during a transient context loss must come back with
    // its original illumination. A software-only session needs no probes.
    get needsLight(){return Boolean(device)||restoring;},
    get backend(){return device?'webgl2':'canvas2d';}};
}
