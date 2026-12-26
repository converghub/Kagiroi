import { applyFace } from './outline.mjs';
import { notePainter, assertPlan, sameLayout, equalPixels } from './painter.mjs';

// Lives only in the DisplayOS worker. A shadow has neither a StorageOS port
// nor a launcher, ticket, socket or token. Only its pixels can affect a vote.
export function exchangeRenderer(module, api, prepareExchange) {
  const live = notePainter(api);
  let active = 0, pending, fault, last = 0, serial = 0;
  async function twins(plan) {
    const face = await prepareExchange();
    const make = async () => {
      const copy = (await WebAssembly.instantiate(module)).exports;
      applyFace(copy,face);
      return notePainter(copy);
    };
    const [old, next] = await Promise.all([make(),make()]);
    return { old, next, plan };
  }
  async function switchPlan(plan, arm) {
    if (plan !== 0) assertPlan(plan);
    pending = null;
    fault = null;
    if (arm) {
      if (!plan) throw Error('修正版を選んでください。');
      pending = await twins(plan);
    } else active = plan;
    // A consumer always gets a complete first frame for the new setting.
    last = 0;
    return { active, armed:Boolean(pending) };
  }
  function draw(state, seen, composing=false) {
    let transition;
    if (composing && (pending || fault)) {
      const started = performance.now();
      const proof = pending || fault;
      const inject = Boolean(fault);
      const prior = active;
      pending = null;
      fault = null;
      try {
        const a = proof.old.draw(state,0,false);
        const b = proof.next.draw(state,proof.plan,false);
        if (inject) b.pixels[0] ^= 1;
        if (!sameLayout(a,b) || !equalPixels(a.pixels,b.pixels))
          throw Error('描画の相違');
        if (inject) throw Error('故障を検出できませんでした。');
        active = proof.plan;
        fault = proof;
        transition = { event:'switched', prior, active };
      } catch (error) {
        active = prior;
        transition = { event:inject && error.message === '描画の相違' ? 'recovered' : 'rejected',
          prior, active, reason:error.message };
      }
      transition.ms = performance.now()-started;
      last = 0;
    }
    let frame;
    try {
      frame=live.draw(state,active,Boolean(last && seen===last));
    } catch (error) {
      if (!active) throw error;
      // The input has already been accepted. Never replay a command, save,
      // application or datagram on behalf of a renderer.
      const prior = active;
      pending = fault = null;
      active = 0;
      last = 0;
      const now=performance.now();
      frame=live.draw(state,0,false);
      transition={ event:'fallback', prior, active, reason:error.message, ms:performance.now()-now };
    }
    last=++serial;
    return { ...frame, serial, active, transition };
  }
  return { draw, switchPlan, compilePanel:live.compilePanel };
}
