// All measurements and the independent reconstruction run away from
// desktop input. Only pure observations and a recipe return to the page.
import {bundleGeneration as build} from '../assets.mjs';
import {demand} from './code.mjs';
import {recheck} from './evidence.mjs';
import {identity,race} from './race.mjs';
import {inspectPath,review} from './review.mjs';
import {ask,onDevice} from './partner.mjs';
import {invitation} from './cards.mjs';

self.onmessage = async ({data})=>{
  try {
    const {root,parent,topology,id,skipped,prior,task} = data;
    demand(await identity(parent) === id);
    const progress=(step,round)=>postMessage({step,round});
    if (data.path!==undefined) {
      const evidence=await inspectPath(root,topology,data.path,build,(n,total)=>progress('visit',[n,total]));
      postMessage({evidence});
      return;
    }
    if (prior) {
      const evidence=await review(root,topology,prior,i=>progress('rebuild',[i,prior.rows.length]),build);
      postMessage({evidence});
      return;
    }
    if (data.check) {
      const selected=await recheck(root,parent,topology,data.check,skipped,task.faults,build);
      postMessage({evidence:{checked:true,choice:selected ? await identity(selected) : null}});
      return;
    }
    if (data.token) task.visiting=await invitation(data.token,build);
    if (data.mentor) {
      demand(!data.token && task.width>0 && task.advice===undefined && !task.consult);
      task.consult=sample=>{
        if (onDevice(data.mentor)) progress('consult',sample);
        return ask(data.mentor,sample,self.location);
      };
    }
    const {evidence}=await race(parent,topology,skipped,progress,task);
    postMessage({evidence});
  } catch {
    postMessage({failed:true});
  }
};
