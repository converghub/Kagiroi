import { loadNight } from './night-mesh.mjs';
import { nightFlight } from './night-lens.mjs';
import { makeNightRenderer } from './night-gl.mjs';
import { paintSoftware } from './night-software.mjs';
import { signals, referenceTraffic } from './night-signals.mjs';
import { crane } from './ink-crane.mjs';
import { nightSource } from './night-source.mjs';

export async function createNight(signal,light=true) {
  const hub=await loadNight('nexus',signal,light);
  if(signal.aborted)throw signal.reason;
  const lens=nightFlight(hub.network);
  const city=[hub];
  let corridor,pending;
  return {
    lens,network:hub.network,source:nightSource.source,
    async prepare(scene) {
      if(scene!=='corridor' || corridor)return;
      pending??=loadNight(scene,signal).finally(()=>{pending=null;});
      corridor=[hub,await pending];
    },
    draw(stage,mesh,w,h,dirty,moving,time,state,hover,flashes,reveal,reduced) {
      // The reference painter has only the native districts to show.
      lens.outer=stage.backend==='webgl2';
      const cam=Object.assign(lens.project(w,h,reveal),{calm:reduced,rush:lens.rush});
      const layers=lens.scene==='nexus'?city:corridor;
      const clock=state.recorded?0:time;
      const bird=crane(cam,mesh.folds,lens.pose,state.history?time:clock,lens.bank,false,true);
      const g=stage.draw({scene:lens.scene,cam,dirty,moving,steady:!reduced,create:makeNightRenderer,
        paint:render=>render(cam,layers,bird,clock),
        fallback:(ctx,cam,fast)=>paintSoftware(ctx,cam,layers,fast)});
      if(stage.backend==='canvas2d') {
        referenceTraffic(g,cam,hub.network,clock);
        bird.fallback(g);
      }
      if(state.history)return state.history.paint(g,cam,hub.network,time,reduced);
      return signals(g,cam,hub.network,state,clock,hover,flashes,lens.scene);
    }
  };
}
