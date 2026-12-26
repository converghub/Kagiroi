// How a hand on the keys, the wheel or the glass becomes flight. Speed
// builds up and runs out instead of switching on and off, and Shift opens
// the throttle. Used by both worlds of the city; without a frame loop
// (reduced motion) every change is immediate.
const {exp,hypot,min,max,abs,log}=Math;
export const throttle=3.4;

export function glider() {
  const v=[0,0,0];
  let thrust=0;
  return {
    // `keys` gives the direction, `cruise` the speed. Returns the distance
    // covered as [ahead, aside, upward], or null when standing still.
    step(dt,keys,cruise,instant=false) {
      const want=[keys.has('w')-keys.has('s'),keys.has('d')-keys.has('a'),keys.has('e')-keys.has('q')];
      const n=hypot(...want), quick=n && keys.has('shift')?throttle:1;
      const k=instant?1:1-exp(-dt*(n?5.5:3.6));
      for(let i=0;i<3;i++) v[i]+=((n?want[i]/n*cruise*quick:0)-v[i])*k;
      thrust=instant?0:thrust+((n && quick>1?1:0)-thrust)*(1-exp(-dt*3.2));
      const speed=hypot(...v);
      if(!n && speed<cruise*.012+.02) {v.fill(0);if(thrust<.01)thrust=0;return null;}
      return v.map(s=>s*dt);
    },
    stop(){v.fill(0);thrust=0;},
    get moving(){return v.some(Boolean)||thrust>0;},
    get thrust(){return thrust;}
  };
}

// The view goes on turning when it is let go, and settles.
export function spinner() {
  let x=0,y=0,at=0,sx=0,sy=0;
  return {
    drag(dx,dy,now) {
      const dt=min(.12,max(.004,(now-at)/1000));
      at=now;
      x+=(dx/dt-x)*.45;y+=(dy/dt-y)*.45;
      sx=sy=0;
    },
    release(now) {
      // Held still before letting go: no spin.
      if(now-at<70 && hypot(x,y)>90) {const f=min(1,2600/hypot(x,y));sx=x*f;sy=y*f;}
      x=y=0;
    },
    step(dt) {
      if(!sx && !sy) return null;
      const out=[sx*dt,sy*dt], k=exp(-dt*3.4);
      sx*=k;sy*=k;
      if(hypot(sx,sy)<4) sx=sy=0;
      return out;
    },
    stop(){sx=sy=x=y=0;},
    get moving(){return Boolean(sx||sy);}
  };
}
// Ease a distance toward where the wheel has asked it to be.
export function approach(now,goal,dt) {
  const next=now*(goal/now)**(1-exp(-dt*11));
  return abs(log(goal/next))<.002?goal:next;
}
