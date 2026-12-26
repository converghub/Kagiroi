import {study} from './recovery-study.mjs';

self.onmessage=async({data})=>{
  self.onmessage=null;
  try {
    const report=await study(data,event=>self.postMessage({event}));
    self.postMessage({report});
  } catch(error) {
    self.postMessage({error:error.message});
  }
};
