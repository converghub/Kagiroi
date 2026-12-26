// Device-local observations. The collector takes only durations, capacities
// and candidate ranks. Never pass an input event, draft or conversion here.
export const usageKey='kagiroi.dawn.daily-observations.v1';
export const dayJst=(ms=Date.now())=>Math.floor((ms+32400000)/86400000);
const bounded=(n,max)=>Number.isInteger(n) && n>=0 && n<=max;
const hash=value=>typeof value==='string' && /^[a-f0-9]{64}$/.test(value);
const bootId=value=>typeof value==='string' && /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(value);
const pages=value=>bounded(value,4294967296) && value>0 && value%65536===0;
const age=n=>bounded(n,365250);
const elapsed=n=>bounded(n,864000000);
const vector=(data,valid)=>Array.isArray(data) && data.length<=32 && data.every(valid);
const readError='計測記録を確認できません。保存を止めました。';
function valid(row) {
  if(!Array.isArray(row) || row.length!==7) return false;
  const [day,build,id,resources,kana,ime,ranks]=row;
  return age(day) && hash(build) && bootId(id) &&
    (resources===null || Array.isArray(resources) && resources.length===3 &&
      elapsed(resources[0]) && pages(resources[1]) && pages(resources[2])) &&
    vector(kana,elapsed) && vector(ime,elapsed) && vector(ranks,n=>bounded(n+3,6));
}
function decode(raw) {
  if(raw===null) return null;
  if(typeof raw!=='string' || raw.length>65536) throw Error(readError);
  const [version,morning,rows]=JSON.parse(raw);
  if(version!==1 || !(morning===null || age(morning)) || !Array.isArray(rows) || rows.length>56 ||
      JSON.stringify([version,morning,rows])!==raw || !rows.every(valid)) throw Error(readError);
  const days=new Map(),seen=new Set();
  for(const [day,,id] of rows) {
    const key=day+'-'+id;
    days.set(day,(days.get(day)??0)+1);
    if(days.size>7 || days.get(day)>8 || seen.has(key)) throw Error(readError);
    seen.add(key);
  }
  return {morning,rows};
}
function append(rows,row) {
  const today=row[0];
  const recent=rows.filter(r=>today-6<=r[0] && r[0]<today);
  const older=rows.filter(r=>r[0]===today && r[2]!==row[2]).slice(-7);
  return [...recent,...older,row];
}

// One row per boot and JST day. A long-lived session crossing midnight
// has no new boot time for the next day. Duration units are tenths of ms.
export function dailyTrace({store,writable,day=dayJst,later=fn=>setTimeout(fn,600),change=()=>{}}) {
  let raw,history=null,reason='',session=[],active,scheduled=false,dirty=false;
  const issue=message=>{
    history=null;
    reason=message;
    change();
    return false;
  };
  function persist(next) {
    if(!writable()) return false;
    try {
      const storage=store();
      if(raw===undefined || storage.getItem(usageKey)!==raw)
        return issue('別の画面で変更されました。上書きせず保存を止めました。');
      if(next && next.rows.some(row=>row[0]>day()))
        return issue('端末の日付が過去に戻りました。保存を止めました。');
      const text=next===null?null:JSON.stringify([1,next.morning,next.rows]);
      if(text===null) storage.removeItem(usageKey);
      else {
        decode(text);
        storage.setItem(usageKey,text);
      }
      if(storage.getItem(usageKey)!==text) throw Error();
      raw=text;
      history=next;
      dirty=false;
      reason='';
      return true;
    } catch {return issue('計測記録を変更できません。保存先を確認してください。');}
  }
  function flush() {
    if(!dirty || !history) return;
    persist(history);
  }
  function record(row) {
    if(!valid(row))return;
    active=row;
    session=append(session,row);
    if(!history || !writable()) return;
    if(history.rows.some(r=>r[0]>day())) {issue('端末の日付が過去に戻りました。保存を止めました。');return;}
    history.rows=append(history.rows,row);
    dirty=true;
    if(!scheduled) {
      scheduled=true;
      later(()=>{scheduled=false;flush();});
    }
  }
  function sample(column,value) {
    if(!active || !writable())return;
    const row=active[0]===day()?active.slice():[day(),active[1],active[2],null,[],[],[]];
    row[column]=[...row[column].slice(-31),value];
    record(row);
  }
  return {
    start(build,id,ms,kernel,supervisor) {
      if(active)return;
      try {
        raw=store().getItem(usageKey);
        history=decode(raw);
      } catch {issue(readError);}
      record([day(),build,id,[Math.round(ms*10),kernel,supervisor],[],[],[]]);
      flush();
    },
    preview:(kana,ms)=>{if(typeof kana==='boolean' && Number.isFinite(ms) && ms>=0) sample(kana?4:5,Math.round(ms*10));},
    choice:(original,shown)=>{if(bounded(original,3) && bounded(shown,3)) sample(6,original-shown);},
    flush,
    inspect:()=>({enabled:Boolean(history),stored:raw!=null,available:raw!==undefined && Boolean(active),
      morning:history?.morning!=null,reason,today:day(),rows:history?.rows??session}),
    enable:()=>raw===null && Boolean(active) && persist({morning:null,rows:session}),
    clear() {
      if(raw==null || !persist(null))return false;
      session=[];
      if(active)active=[day(),active[1],active[2],null,[],[],[]];
      return true;
    },
    greet:on=>Boolean(history) && typeof on==='boolean' && persist({...history,morning:on?day():null}),
    due:()=>Boolean(history && history.morning!==null && history.morning<day() && writable()),
    claim:()=>history?.morning!=null && history.morning<day() && persist({...history,morning:day()})
  };
}

function percentile(values,p) {
  if(!values.length)return null;
  return [...values].sort((a,b)=>a-b)[Math.ceil(values.length*p/100)-1];
}
export function daySummary(log,day) {
  const all=log.filter(r=>r[0]===day), boots=all.map(r=>r[3]).filter(Boolean);
  const kana=all.flatMap(row=>row[4]), ime=all.flatMap(row=>row[5]), choices=all.flatMap(row=>row[6]);
  return {
    boot:percentile(boots.map(r=>r[0]),50),
    bytes:percentile(boots.map(r=>r[1]+r[2]),50),
    kana:percentile(kana,95),ime:percentile(ime,95),
    ranks:choices.length?choices.reduce((total,n)=>total+n,0):null,
    counts:[boots.length,boots.length,kana.length,ime.length,choices.length]
  };
}
