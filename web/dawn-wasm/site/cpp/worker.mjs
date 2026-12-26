import {loadKit} from './sdk.mjs';
import {compete} from './compare.mjs';

let kit,history;
self.onmessage = async ({data:{id,bytes,source,input,tune}})=>{
  const progress = (stage,running=false)=>postMessage({id,stage,running});
  try {
    if (!kit) kit=await loadKit(bytes,progress);
    const result = await compete(kit,source,input,tune,history,progress);
    history = result.history;
    delete result.history;
    postMessage({id,result},result.image?[result.image.buffer]:[]);
  } catch (error) {
    postMessage({id,error:error.message||'実行を中断しました。'});
  }
};
