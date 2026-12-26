import { camera, approachView } from '../spatial/camera.mjs';
import { clamp } from './ink-world.mjs';
import { approach, glider } from '../spatial/motion.mjs';

const {sin,cos,min,max,atan2,hypot,PI}=Math;
// The great arches of the outer world stand 1100 from the core.
const far=3400;
const dot=(a,b)=>a[0]*b[0]+a[1]*b[1]+a[2]*b[2];

function opening(network,scene,aspect) {
  const index=scene==='corridor'?2:0;
  const corridor=scene==='corridor';
  const weight=clamp((1.48-aspect)/.94,0,1);
  const a=network.lenses[index],b=network.lenses[index+1];
  const f=a.map((n,i)=>n+(b[i]-n)*weight);
  const [x,y,z,yaw,angle,roll,half]=f;
  const pitch=angle+(corridor?-.123:.046);
  const distance=scene==='nexus'?hypot(x-network.center[0],y-network.center[1],z-network.center[2]):12;
  const view={x:x+sin(yaw)*cos(pitch)*distance, y:y-sin(pitch)*distance,
    z:z-cos(yaw)*cos(pitch)*distance, yaw,pitch,roll,distance,half};

  // The film's eye and actor are supplied in world space. Retain the
  // eye-relative fold matrix so turning the camera carries the bird.
  const lens=camera({...view, x,y,z,pitch:angle,distance:0},1600,1000);
  const body=camera({x:0,y:0,z:0,half,distance:1,yaw:-f[10]+(corridor?.71:.10),pitch:-f[11],roll:f[12]},1600,1000);
  const pose=new Float32Array(23);
  const size=f[13]*(corridor?1.01:.84);
  const delta=[f[7]-x,f[8]-y+(corridor?.31:.075),f[9]-z];
  for(const [j,v] of [body.right,body.up,body.forward,delta].entries()) {
    const k=j===3?1:j===2?-size:size;
    pose[7+4*j]=dot(lens.right,v)*k;
    pose[8+4*j]=dot(lens.up,v)*k;
    pose[9+4*j]=-dot(lens.forward,v)*k;
  }
  return {view,pose};
}

function stop(network,id) {
  const {stations,center}=network;
  const p=id===0?center:stations[id-1];
  const angle=atan2(center[0]-p[0],p[2]-center[2]);
  return {x:p[0],y:p[1]+(id?3:0),z:p[2],yaw:id?angle:.14,
    pitch:id?.30:.13,roll:0,half:.54,distance:id?17:24};
}

// DisplayOS is given the tour sampled from here. The page alone has the ring
// cities, so only its flight (`outer`) draws back far enough to show them.
export function nightFlight(network,{outer=false}={}) {
  let name='nexus', view, pose, home, aspect=0, transition, track=null, anchored=true, bank=0;
  let reach=null, surge=0;
  const glide=glider();
  const aim=(next,duration)=>{
    if(!view || !duration){view=next;transition=null;return;}
    const d=next.yaw-view.yaw;
    transition={from:view,to:next,yaw:atan2(sin(d),cos(d)),elapsed:0,duration};
  };
  function resize(w,h) {
    if (aspect===w/h) return;
    aspect=w/h;
    const base=home=opening(network,name,aspect);
    pose=base.pose;
    if(anchored) view={...base.view};
  }
  function enter(scene) {
    name=scene;
    track=transition=reach=null;
    glide.stop();
    bank=0;
    anchored=true;
    const base=home=opening(network,name,aspect||1.6);
    pose=base.pose;
    view={...base.view};
  }
  const at=other=>{
    const now=transition?.to??view;
    return Object.keys(other).every(k=>Math.abs(now[k]-other[k])<1e-6);
  };
  function vista() {
    const {center:[x,y,z]}=network, {yaw,half}=home.view;
    // The whole tree, the hanging rings around it and the arches behind.
    return {x,y:y+82,z,yaw:yaw-.35,pitch:.235,roll:.035,half,distance:aspect<1?760:540};
  }
  const steer=()=>{track=transition=null;anchored=false;};
  const halt=()=>{glide.stop();reach=null;};
  function focus(id,instant,destination) {
    steer();
    halt();
    if (id<0) {enter(name);return;}
    aim(destination ?? stop(network,id),instant?0:id===0?1.28:1.52);
  }
  // The opening view first. From there, step back until the world shows whole.
  function overview(instant) {
    if(!outer || !home || name!=='nexus' || !at(home.view)) {enter(name);return;}
    steer();
    halt();
    aim(vista(),instant?0:2.8);
  }
  function tour(reduced) {
    if (track!==null || reduced) {steer();return;}
    halt();
    anchored=false;
    track=0;
    transition=null;
  }
  function step(dt,keys,instant=false) {
    bank*=Math.exp(-dt*4.5);
    let hurry=0;
    if(outer && (keys.size || glide.moving) && !transition && track===null) {
      const go=glide.step(dt,keys,max(11,view.distance*.62),instant);
      hurry=glide.thrust;
      if(go) {
        const [along,side,up]=go;
        view.x=clamp(view.x+sin(view.yaw)*along+cos(view.yaw)*side,-980,980);
        view.y=clamp(view.y+up,-280,760);
        view.z=clamp(view.z-cos(view.yaw)*along+sin(view.yaw)*side,-1080,900);
        bank+=clamp(side*.05,-.05,.05);
      }
    } else if(!outer && keys.size) {
      steer();
      const speed=dt*max(10,view.distance*.74);
      const along=(keys.has('w')-keys.has('s'))*speed;
      const side=(keys.has('d')-keys.has('a'))*speed;
      view.x=clamp(view.x+sin(view.yaw)*along+cos(view.yaw)*side,-560,550);
      view.y=clamp(view.y+(keys.has('e')-keys.has('q'))*speed,-210,320);
      view.z=clamp(view.z-cos(view.yaw)*along+sin(view.yaw)*side,-660,460);
      bank+=side*.14;
    } else if (transition) {
      const t=min(1,(transition.elapsed+=dt)/transition.duration), k=t*t*(3-2*t);
      const {from,to,yaw}=transition;
      if(Math.abs(to.distance-from.distance)>120) hurry=4*t*(1-t);
      view={};
      for(const id of Object.keys(to)) view[id]=from[id]+(to[id]-from[id])*k;
      view.yaw=from.yaw+yaw*k;
      view.y+=sin(t*PI)*(name==='nexus'?2.53:1.15);
      bank=sin(t*PI)*clamp(yaw*.28,-.62,.62);
      if(t===1){transition=null;view=to;}
    } else if (track!==null) {
      // Follow a continuous flight through the lamps and up to the
      // communications sphere. Manual input always cancels the autopilot.
      if(name==='corridor') {
        const u=min(1,track/9), base=home.view;
        view={ ...base,x:base.x+sin(u*PI)*3.46,y:base.y+3.3*u+sin(u*PI)*1.2,
          z:base.z-u*20.5,yaw:base.yaw-.26*sin(u*PI),roll:base.roll-.12*sin(u*PI*2)};
        bank=.51*cos(u*2*PI);
        if(u>=1)track=null;
      } else {
        const u=min(1,track/22), base=home.view;
        const f=sin(u*PI)**2, away=outer?f*f:0;
        view={...base,yaw:base.yaw+2*PI*u,roll:base.roll*cos(u*PI*2),pitch:base.pitch+.24*f-.17*away,
          y:base.y+74*away,distance:base.distance+14*f+(aspect<1?560:400)*away};
        bank=.43*sin(PI*u);
        if(u>=1)track=null;
      }
      if(track!==null) track+=dt;
    }
    if(reach!==null && !transition && track===null) {
      view.distance=approach(view.distance,reach,dt);
      if(view.distance===reach) reach=null;
    }
    surge+=(hurry-surge)*(1-Math.exp(-dt*5));
    if(surge<.002) surge=0;
    bank=clamp(bank,-1,1);
  }
  return {enter,resize,focus,overview,tour,step,steer,
    stop() {
      if(reach!==null) view.distance=reach;
      halt();
      surge=0;
      if(transition) view=transition.to;
      track=transition=null;
      bank=0;
    },
    set outer(value){outer=value;},
    // How far the throttle is open, or a long climb under way: 0 to 1.
    get rush(){return surge;},
    get moving(){return Boolean(transition)||track!==null||reach!==null||glide.moving||surge>0;},
    get touring(){return track!==null;},
    get pose(){return pose;},get bank(){return bank;},get scene(){return name;},
    project:(width,height,reveal)=>camera({...approachView(view,reveal),half:view.half*(1+.2*surge),aperture:1.55*(1+.2*surge),far,
      // Far out, spend the depth buffer on the far things.
      near:outer?clamp(view.distance*.0026,.045,1.8):.045},width,height),
    rotate(dx,dy) {
      steer();
      view.yaw-=dx*.005;
      view.pitch=clamp(view.pitch+dy*.0036,-1.2,1.34);
      bank=clamp(bank-dx*.039,-1,1);
    },
    zoom(factor,instant=true) {
      steer();
      if(outer && !instant) reach=clamp((reach??view.distance)*factor,1.05,1150);
      else view.distance=clamp(view.distance*factor,1.05,outer?1150:720);
    }
  };
}
