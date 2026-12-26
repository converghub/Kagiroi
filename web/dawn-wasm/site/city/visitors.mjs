// Public test cities are signed independently of the executable bundle.
// Nothing is fetched until requested, and fetching never adds a visit.
import { checkBuild, tokenLimit, verifyLetter } from './letters-wire.mjs';

export const visitsLimit = 2 * tokenLimit + 16;

export function availableHere() {
  return /^\/kagiroi-web\/[0-9a-f]{64}\/city\//.test(new URL(import.meta.url).pathname);
}

export async function readVisits(raw,build) {
  checkBuild(build);
  if (typeof raw!=='string' || raw.length>visitsLimit) throw Error('案内の大きさが不正です。');
  const rows=JSON.parse(raw);
  if (!Array.isArray(rows) || rows.length!==2 || rows.some(item=>typeof item!=='string'))
    throw Error('訪問先の形式が違います。');
  const cards=[];
  for (const token of rows) {
    const e=await verifyLetter(token,build);
    if (e.kind!=='offer' || e.seq!==1 || e.origin!==null || !e.hint || e.trial.samples!==132 || e.trial.author!=='local-model' ||
        cards.some(c=>c.id===e.id || c.run===e.trial.run))
      throw Error('別の街で確かめた提案が必要です。');
    cards.push({token,id:e.id,name:e.name,plan:e.plan,run:e.trial.run});
  }
  return cards;
}

export async function publicVisits(build,signal) {
  checkBuild(build);
  const response=await fetch('/kagiroi-space/visits.json',{
    method:'GET',credentials:'omit',mode:'same-origin',redirect:'error',cache:'no-cache',
    referrerPolicy:'no-referrer',signal
  });
  if(!response.ok || !/^application\/json(?:;|$)/i.test(response.headers.get('content-type')??'') ||
      !response.body) throw Error('この配布に対応する街の案内が見つかりません。');
  const reader=response.body.getReader();
  const data=new Uint8Array(visitsLimit);
  let length=0;
  try {
    while(true) {
      const {value,done}=await reader.read();
      if(done)break;
      if(value.length>data.length-length)throw Error('案内の大きさが不正です。');
      data.set(value,length);
      length+=value.length;
    }
  } finally {await reader.cancel();}
  return readVisits(new TextDecoder('utf-8',{fatal:true}).decode(data.subarray(0,length)),build);
}
