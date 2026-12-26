import {bundleGeneration as build} from '../assets.mjs';
import {tokenLimit} from '../city/letters-wire.mjs';
import {pathLimit} from './cards.mjs';
import {demand} from './code.mjs';
import {decide} from './evidence.mjs';
import {activeRows,checksum,keyFor,lastId,limit,openJournal,skipped} from './journal.mjs';
import {identity,replayStep} from './race.mjs';
import {matchesRequest,onDevice} from './partner.mjs';
import {restrictions} from './pressure.mjs';
import {inherited} from './genetics.mjs';

async function load(file,record) {
  demand(Number.isSafeInteger(record?.size) && record.size>0 && record.size<=512*1024 &&
    /^sha256-[A-Za-z0-9+/]{43}=$/.test(record.integrity));
  const response = await fetch(new URL('../'+file,import.meta.url),{
    integrity:record.integrity,cache:'force-cache',credentials:'omit',mode:'same-origin',redirect:'error'
  });
  demand(response.ok);
  const bytes = new Uint8Array(await response.arrayBuffer());
  demand(bytes.length === record.size);
  return bytes;
}

export function createCompiler(manifest,runtime,adapter) {
  const events = new EventTarget(), stop = new AbortController();
  const emit = () => events.dispatchEvent(new Event('change'));
  let root,topology,journal,release,cancel,study=null;
  let allowed, closed=false, busy=false, status='starting', ready=false, stage=null, checked=false;
  let active=[], liveGeneration=0, last=null, retired=false;
  const live=()=>active.at(-1);
  const change=(next,detail=null)=>{
    status=next;
    stage=detail;
    emit();
  };
  const fail=()=>{ready=false;change('blocked');};
  function check(generation) {
    const state=runtime.continuity();
    demand(!closed && !state.blocked && state.generation===generation && allowed());
  }

  async function runWorker(input) {
    const {prior}=input;
    const worker=new Worker(new URL('./worker.mjs',import.meta.url),{type:'module'});
    let timer;
    try {
      return await new Promise((resolve,reject)=>{
        cancel=()=>reject(Error('比較を中止しました。'));
        timer=setTimeout(cancel,prior?Math.min(300000,60000+8000*prior.rows.length):input.path?180000:onDevice(input.mentor)?110000:60000);
        worker.onerror=cancel;
        worker.onmessageerror=cancel;
        worker.onmessage=({data})=>{
          if (data.failed) cancel();
          else if (data.step) change(data.step,data.round);
          else resolve(data.evidence);
        };
        worker.postMessage(input);
      });
    } finally {
      cancel=null;
      clearTimeout(timer);
      worker.terminate();
    }
  }

  async function experiment(pair,prior,width=0,token=null,mentor=null) {
    const task={width,faults:restrictions(journal.snapshot.rows,pair.id)};
    if (mentor==='genetic') {
      demand(!token && !prior && width>0);
      task.search=mentor;
      task.prior=inherited(activeRows(journal.snapshot).at(-1)?.evidence);
      mentor=null;
    }
    const input={root,topology,id:pair.id,parent:pair.source,prior,skipped:skipped(journal.snapshot),task,token};
    if (prior) return runWorker(input);
    const generation=liveGeneration;
    const result=await runWorker({...input,mentor});
    check(generation);
    change('verify');
    // The first worker has already been terminated. A fresh instance
    // independently profiles the parent and rebuilds every child.
    const proof=await runWorker({...input,check:result});
    demand(matchesRequest(result.advice,mentor) && proof.checked && proof.choice===result.winner && (result.visiting?.token ?? null)===token &&
      (result.traffic?.width ?? 0)===width && result.search?.method===task.search &&
      JSON.stringify(result.search?.prior)===JSON.stringify(task.prior));
    return result;
  }

  async function publish(next,prior,kind,row) {
    const generation=liveGeneration;
    check(generation);
    const ids={from:live().id,to:next.at(-1).id,standby:prior.id};
    change('install');
    let prepared=false, committed=false;
    try {
      const totalMs=await adapter.install(generation,next.at(-1).source,prior.source,ids,()=>{
        check(generation);
        journal.prepare(kind,row);
        prepared=true;
      },exchange=>{
        const after=exchange.continuity;
        check(generation+1);
        demand(after.mirrored && after.matched>=2 && after.sequence===after.matched+after.recovered);
        const proof={boot:after.boot,from:ids.from,to:ids.to,standby:ids.standby,
          generation:after.generation,sequence:after.sequence,matched:after.matched,
          pauseMs:exchange.pauseMs,units:exchange.units,launcher:exchange.launcher};
        // This callback either finishes synchronously or the old pair
        // remains running. No later call can slip between these steps.
        journal.finish(proof);
        active=next;
        liveGeneration=after.generation;
        last=proof;
        committed=true;
      });
      demand(committed && !retired && liveGeneration===generation+1);
      last={...last,totalMs};
    } catch (error) {
      if (prepared && !committed) {
        try { journal.fail(); } catch { fail(); }
      }
      throw error;
    }
  }

  async function resume() {
    const rows=activeRows(journal.snapshot);
    if (journal.snapshot.rows.length) {
      change('restore');
      const result=await experiment(live(),journal.snapshot);
      demand(result.active===lastId(journal.snapshot) && result.attempts===journal.snapshot.rows.length);
    }
    checked=true;
    if (!rows.length) return;
    const next=[live()];
    for (const {evidence} of rows) {
      check(liveGeneration);
      const chosen=decide(evidence);
      const source=await replayStep(next.at(-1).source,chosen);
      next.push({id:chosen.id,source});
      // Yield to rendering between generations, never inside a handoff.
      await new Promise(resolve=>setTimeout(resolve,0));
    }
    demand(next.at(-1).id===lastId(journal.snapshot));
    await publish(next,next.at(-2),'start');
  }

  async function start(canChange) {
    if (allowed) return;
    allowed=canChange;
    try {
      demand(location.hostname==='127.0.0.1' && manifest.linux_userland===false);
      const [kernel,orchestrator,config]=await Promise.all([
        load('kernel.wasm',manifest.kernel),load('orchestrator.wasm',manifest.orchestrator),
        load('orch_topology.toml',manifest.topology)
      ]);
      root={kernel,orchestrator};
      topology=config;
      const id=await identity(root);
      if (closed) return;
      active=[{id,source:root}];
      await navigator.locks.request(keyFor(id,build),{ifAvailable:true},async lease=>{
        if (!lease) return change('other');
        const stopped=new Promise(resolve=>{ release=resolve; });
        if (closed) return;
        journal=await openJournal(localStorage,id,build);
        check(0);
        await resume();
        ready=true;
        change(active.length>1?'restored':'ready');
        if (!closed) await stopped;
      });
    } catch { if (!closed) fail(); }
  }

  // The explicit study lasts for one four-event observation, one
  // improvement and, only for that same revision, at most one repair.
  // It never survives a restart or follows an unrelated manual edit.
  function observeEdits(mentor=null) {
    if (!ready || busy || closed || !allowed()) return;
    if (study) { study=null;change('stopped');return; }
    study={phase:'watch',events:0,width:1,slow:0,peak:0,id:null};
    if (mentor) study.mentor=mentor;
    change('watch');
  }

  function sample(ms,depth) {
    if (study?.phase!=='watch' || !ready || closed || busy || !allowed()) return;
    if (!Number.isFinite(ms) || ms<0 || !Number.isInteger(depth) || depth<1) return;
    if (depth>8) {
      study=null;
      return change('capacity');
    }
    study.events++;
    study.width=Math.max(study.width,depth);
    study.peak=Math.max(study.peak,Math.round(ms));
    if (ms>1000/60) study.slow++;
    if (study.events<4) return change('watch');
    study.phase='measure';
    void compare(1,study);
  }

  async function inspectDelivery(path,signal) {
    demand(ready && !busy && !study && !closed && typeof path==='string' && path.length<=pathLimit);
    signal.throwIfAborted();
    const prior=status, detail=stage, generation=liveGeneration;
    check(generation);
    busy=true;
    change('delivery');
    const stopVisit=()=>cancel?.();
    signal.addEventListener('abort',stopVisit,{once:true});
    try {
      const receipt=await runWorker({root,parent:root,id:active[0].id,topology,path});
      check(generation);
      signal.throwIfAborted();
      return receipt;
    } finally {
      signal.removeEventListener('abort',stopVisit);
      busy=false;
      if (generation===liveGeneration && ready) change(prior,detail);
      else emit();
    }
  }

  async function compare(amount,session=null,token=null,breed=false) {
    if (!ready || busy || closed || ![1,3].includes(amount)) return;
    if (session!==study) return;
    busy=true;retired=false;
    let applied=false;
    try {
      for (let i=0;i<amount;i++) {
        const generation=liveGeneration, parent=live();
        check(generation);
        if (active.length>limit || journal.snapshot.rows.length>=64) return change('full');
        change('read');
        const genetic=breed || session?.mentor==='genetic';
        const width=session?.width ?? (breed?(activeRows(journal.snapshot).at(-1)?.evidence.traffic?.width??1):0);
        const mentor=genetic?'genetic':session?.phase==='measure'?session.mentor:null;
        const event=await experiment(parent,null,width,token,mentor);
        check(generation);
        const chosen=decide(event);
        demand(event.base.id===parent.id);
        const row={evidence:event,digest:await checksum(event),at:Date.now()};
        check(generation);
        if (!chosen) {
          journal.record(row);
          return change(event.stop?'end':'kept');
        }
        // The Worker supplies a recipe, never executable bytes. Recreate
        // it on this page from the same source as the active desktop.
        const source=await replayStep(parent.source,chosen);
        check(generation);
        await publish([...active,{source,id:chosen.id}],parent,'test',row);
        retired=false;
        applied=true;
        if (session?.phase==='measure') {
          session.id=chosen.id;
          session.phase='guard';
          change('watching');
        } else if (session?.phase==='repair') {
          study=null;
          change('renewed');
        } else change('advanced');
      }
    } catch { if (ready && !retired && !closed) change('failed'); }
    finally { if (session && !applied) study=null;busy=false;emit(); }
  }

  async function withdraw() {
    if (!ready || busy || active.length<=1 || closed) return;
    study=null;
    busy=true;retired=false;
    try {
      const next=active.slice(0,-1);
      await publish(next,next.at(-2) ?? next[0],'withdraw');
      change('returned');
    } catch { if (ready && !retired && !closed) change('failed'); }
    finally { busy=false;emit(); }
  }

  runtime.observe(({detail})=>{
    if (detail.action==='block') { cancel?.();fail();return; }
    if (detail.action!=='recover' || closed || detail.generation!==liveGeneration+1) return;
    cancel?.();
    liveGeneration=detail.generation;
    if (!journal || active.length<=1) return fail();
    const removed=active.pop();
    last={boot:runtime.continuity().boot,from:removed.id,to:live().id,generation:detail.generation,
      sequence:detail.sequence,reason:detail.reason,operation:detail.operation,
      part:detail.part,pauseMs:detail.pauseMs,compareMs:detail.compareMs};
    retired=true;
    try {
      journal.recover(last);
      demand(lastId(journal.snapshot)===live().id);
      const session=study;
      if (session?.phase==='guard' && session.id===removed.id) {
        session.phase='repair';
        // Finish handling this reply first. No request, input or effect
        // is sent a second time to the user's application.
        setTimeout(()=>{
          if (session===study && ready && !closed && !busy && allowed()) void compare(1,session);
        },0);
      } else study=null;
      change('recovered');
    } catch { fail(); }
  },{signal:stop.signal});

  return {
    start,compare:amount=>compare(amount),breed:amount=>compare(amount,null,null,true),withdraw,observeEdits,sample,
    inspectDelivery,
    accept(token) {
      demand(typeof token==='string' && token.length>0 && token.length<=tokenLimit);
      return compare(1,null,token);
    },
    observe(fn,signal){events.addEventListener('change',fn,{signal});},
    state(){return {ready,busy,status,stage:structuredClone(stage),last:last && {...last},study:study && {...study},
      depth:Math.max(0,active.length-1),id:live()?.id,rows:checked ? journal.snapshot.rows : []};},
    close(){
      closed=true;ready=false;study=null;
      stop.abort();
      cancel?.();
      release?.();
    }
  };
}
