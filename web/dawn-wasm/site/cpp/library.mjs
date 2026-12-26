import {distribution,checkKit} from './sdk.mjs';

function access(write,action) {
  return new Promise((resolve,reject)=>{
    const request = indexedDB.open('kagiroi-dawn-cpp-v1',1);
    request.onupgradeneeded = ()=>request.result.createObjectStore('desk');
    request.onerror = ()=>reject(request.error);
    request.onsuccess = ()=>{
      const db = request.result;
      const tx = db.transaction('desk',write?'readwrite':'readonly');
      let result;
      tx.oncomplete = ()=>resolve(result);
      tx.onabort = ()=>reject(tx.error??Error('別の窓で更新されました。ソースを書き出してから開き直してください。'));
      try { action(tx.objectStore('desk'),value=>{ result = value; }); }
      catch (e) { tx.abort(); reject(e); }
      finally { db.close(); }
    };
  });
}
const read = name=>access(false,(store,done)=>{
  const req=store.get(name);
  req.onsuccess=()=>done(req.result);
});
export const previous = ()=>read('main.cpp');
export function save(source,expected) {
  return access(true,(store,done)=>{
    const req=store.get('main.cpp');
    req.onsuccess=()=>{
      if (req.result?.id!==expected) return store.transaction.abort();
      const value={id:crypto.randomUUID(),source};
      store.put(value,'main.cpp');
      done(value);
    };
  });
}

export async function install(file) {
  if (file.size!==distribution.bytes) throw Error(distribution.filename+' を選んでください。');
  await checkKit(await file.arrayBuffer());
  await access(true,store=>store.put(file,distribution.sha256));
}
export async function kit() {
  const local = await read(distribution.sha256).catch(()=>null);
  if (local?.size===distribution.bytes) return local;
  const options={redirect:'error',credentials:'omit',mode:'same-origin'};
  const info = await fetch(new URL('./summary.cpp',import.meta.url),{...options,method:'HEAD',cache:'no-store'});
  if (info.headers.get('X-Kagiroi-CPP')!==distribution.sha256) return null;
  const path='/__kagiroi_local__/cpp/'+distribution.sha256;
  const response=await fetch(path,options);
  if (!response.ok || Number(response.headers.get('Content-Length'))!==distribution.bytes)
    throw Error('開発キットを取得できません。');
  return response.blob();
}
