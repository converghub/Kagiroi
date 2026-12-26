// A recovery record that a person opens as a JSON file. This checks shape and
// cross-references only. The file is never authority for a guest action.
export const maxHistoryBytes=256*1024;
const roles=new Map([[1,'OrchestratorOS'],[2,'DisplayOS'],[3,'StorageOS'],
  [4,'NetworkOS'],[5,'DiagnosticsOS'],[4102,'LinuxCompat']]);
export const processName=pid=>roles.get(pid) ?? 'PID '+pid;
export function eventName({kind,tasks}) {
  if(kind==='attached') return '監督者の再接続';
  if(kind==='worker') return '監督者交代';
  return (kind==='vm'?'QEMU':'PID '+tasks.join('・'))+' 復旧';
}

// What a visitor reads. The names above stay what the archive calls them.
const plain=new Map([[1,'調整'],[2,'表示'],[3,'保存'],[4,'通信'],[5,'診断'],[4102,'Linux']]);
export const plainName=(pid,active=false)=>plain.get(pid) ?? (active?'アプリ ':'PID ')+pid;
export const seconds=ns=>ns>0 && ns<1e7?'0.01 秒未満':(ns/1e9).toFixed(2)+' 秒';
const stories={
  task:['app','アプリ',t=>'アプリを '+t+'で復旧'],
  vm:['os','OS 全体',t=>'OS 全体を '+t+'で復旧'],
  worker:['watch','監督者',t=>'監督者を '+t+'で交代'],
  attached:['watch','監督者',t=>'監督者が '+t+'で再接続']
};
// The record says what came back and how long it took, not why it was gone.
export function eventStory({kind,ns}) {
  const [picture,subject,say]=stories[kind];
  const time=seconds(ns);
  return {picture,subject,time,title:say(time)};
}

const invalid='復旧履歴の形式が一致しません。履歴画面で書き出した JSON を選んでください。';
function check(ok) { if(!ok) throw Error(invalid); }
function fields(value,keys) {
  check(value && typeof value==='object' && !Array.isArray(value) &&
    Object.keys(value).length===keys.length && keys.every(key=>Object.hasOwn(value,key)));
}
const integer=n=>Number.isSafeInteger(n) && n>=0;
const pid=n=>integer(n) && n>0 && n<2**32;
const digest=s=>typeof s==='string' && /^[a-f0-9]{64}$/.test(s);
const generation=s=>typeof s==='string' && /^[1-9][0-9]{0,19}$/.test(s) && BigInt(s)<2n**64n;
const list=(a,max)=>Array.isArray(a) && a.length<=max;
function taskIds(ids) {
  check(list(ids,4) && ids.every(pid) && new Set(ids).size===ids.length);
}

function inspect(data) {
  fields(data,['schema','name','rows','returns','role','acceptance_eligible','release_proof']);
  check(data.schema==='kagiroi.city.history.v1' && data.role==='diagnostic_fallback' &&
    data.acceptance_eligible===false && data.release_proof===false &&
    typeof data.name==='string' && /^[a-z0-9_-]{1,255}\/[a-z0-9_-]{1,255}$/.test(data.name) &&
    list(data.rows,16) && data.rows.length && list(data.returns,32));
  const cuts=new Map();
  let previous;
  for(const row of data.rows) {
    fields(row,['number','parent','at','groups','active','ram','root']);
    const {number,parent,at,groups,active,ram,root}=row;
    // A retained window need not start at 1. Branches can point back
    // beyond the retained window. CPU counters need not be monotone.
    check(generation(number) && (!previous || BigInt(number)===previous+1n) &&
      (parent===0 || (generation(parent) && BigInt(parent)<BigInt(number))) &&
      integer(at) && at>0 && digest(ram) && digest(root) && !cuts.has(root) &&
      list(groups,256) && groups.length);
    previous=BigInt(number);
    let count=0, last=0;
    for(const group of groups) {
      check(list(group,3) && group.length===3);
      const [id,n,ticks]=group;
      check(pid(id) && id>last && integer(n) && n>0 && integer(ticks));
      count+=n;
      check(count<=256);
      last=id;
    }
    taskIds(active);
    check(active.every(id=>!roles.has(id) && groups.some(([p])=>p===id)));
    cuts.set(root,{number,parent,at,groups,active,events:[]});
  }
  for(const event of data.returns) {
    const keys=['key','number','tasks','ns'];
    if(event?.worker===true) keys.push('worker');
    if(event?.attached===true) keys.push('attached');
    fields(event,keys);
    const {key,number,tasks,ns,worker,attached}=event;
    const row=cuts.get(key);
    taskIds(tasks);
    check(row && row.number===number && integer(ns) && (!attached || worker) &&
      (!worker || !tasks.length) && tasks.every(id=>row.active.includes(id)));
    const kind=attached?'attached':worker?'worker':tasks.length?'task':'vm';
    row.events.push({kind,tasks,ns});
  }
  // No memory hash, checkpoint key or file handle crosses into the renderer.
  return {name:data.name,rows:[...cuts.values()]};
}

export function parseHistory(bytes) {
  check(bytes instanceof Uint8Array && bytes.length<=maxHistoryBytes);
  try {
    const text=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(bytes);
    // No legal string contains brackets, escapes or whitespace. Bound nesting
    // before parsing and reject duplicate keys and rounded numeric literals.
    let depth=0;
    for(const c of text) {
      if(c==='{' || c==='[') check(++depth<=5);
      if(c==='}' || c===']') check(--depth>=0);
    }
    const data=JSON.parse(text);
    check(JSON.stringify(data)===text.replace(/[ \n\r\t]/g,''));
    return inspect(data);
  } catch { throw Error(invalid); }
}
