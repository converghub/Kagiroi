import { el, node } from './shell.mjs';
import { mark } from '../marks.mjs';
import { maxHistoryBytes, parseHistory, processName, plainName, eventName, eventStory } from './history.mjs';
import { skyline, paintHistory } from './history-mesh.mjs';
import { openHistoryTheater, theaterSelection } from './history-theater.mjs';

const intro='読むのはこの画面だけです。どこにも送らず、OS も操作しません（256 KiB まで）。';
const malformed='復旧履歴を読めません。画面を含まない電脳都市用の JSON を選んでください。';
const nothing=()=>null;
const ms=n=>n.toLocaleString('ja-JP')+' ms';
const clock=ms=>Math.floor(ms/60000)+':'+String(Math.floor(ms/1000)%60).padStart(2,'0');

// Keep the file and every derived value out of the city's shared model.
// Entering another route or starting a new read revokes outstanding work.
export function mountHistory({available,prepare,refresh,hideMenu,motionAllowed=()=>true,onTheater=()=>{}}) {
  const map=el('map'), canvas=el('flight'), toggle=el('history');
  const get=id=>el('history-'+id);
  const panel=get('panel'), file=get('file'), deck=get('deck'), notice=get('notice');
  const prev=get('prev'), next=get('next'), time=get('time'), stops=get('stops');
  const process=get('process'), event=get('event'), replay=get('replay');
  const watch=get('theater'), sample=get('sample'), steps=get('steps'), icon=get('icon');
  const label=canvas.getAttribute('aria-label');
  const life=new AbortController();
  const listen=(element,type,fn,capture=false)=>element.addEventListener(type,fn,{signal:life.signal,capture});
  let serial=0, pending=null, record=null, index=0, pid=null, action=null, layer=null;
  let sites=[],start=null,playing=false,top=0,bottom=0,dock=null,description=null;
  let theater=null, example=false, longest=1;
  const focus=()=>canvas.focus({preventScroll:true});
  const current=()=>record.rows[index];
  const open=()=>!panel.hidden;
  const bounds=()=>{
    top=el('bar').offsetHeight+16;
    // offsetLeft is the pre-translation left edge, 50% in the centred layout.
    dock=panel.offsetLeft<30?{right:panel.offsetLeft+panel.offsetWidth+6,top:panel.offsetTop-6}:null;
    bottom=dock?0:panel.offsetHeight+16;
  };
  const observer=new ResizeObserver(bounds);
  observer.observe(panel);
  observer.observe(el('bar'));

  function message(text,error=false) {
    notice.setAttribute('role',error?'alert':'status');
    notice.textContent=text;
  }
  // The sentence at the top is the answer; everything under it is the way there.
  function headline(picture,title,meta) {
    icon.replaceChildren(mark(picture));
    get('title').textContent=title;
    get('meta').textContent=meta;
  }
  function invite() {
    headline('clock','復旧履歴','OS がいつ止まり、何秒で戻ったかを見られます');
    sample.hidden=steps.hidden=false;
    watch.hidden=true;
  }
  function clear() {
    ++serial;
    theater?.close();
    watch.disabled=true;
    pending=record=pid=action=layer=start=null;
    sites=[];
    playing=example=false;
    index=0;
    file.value='';
    stops.replaceChildren();
    process.replaceChildren();
    event.replaceChildren();
    prev.disabled=next.disabled=time.disabled=replay.disabled=true;
    time.max=time.value='0';
    time.style.setProperty('--at','0%');
    time.removeAttribute('aria-valuetext');
    get('summary').textContent='';
    invite();
    canvas.setAttribute('aria-label',label);
    if(description!==null)canvas.setAttribute('aria-description',description);
    description=null;
    deck.hidden=true;
    message('');
    el('name').textContent='';
  }
  function close(refocus=false) {
    if(!open())return;
    clear();
    panel.hidden=true;
    map.removeAttribute('data-history');
    toggle.setAttribute('aria-expanded','false');
    get('label').textContent='復旧履歴';
    refresh();
    if(refocus)focus();
  }
  function show() {
    if(open())return;
    hideMenu();
    panel.hidden=false;
    map.setAttribute('data-history','');
    toggle.setAttribute('aria-expanded','true');
    get('label').textContent='履歴を閉じる';
    invite();
    message(intro);
    sample.focus({preventScroll:true});
  }

  // Use the existing flight clock. Hidden tabs do not consume the replay;
  // measured ns are displayed separately and never drive the animation.
  function paint(g,cam,network,clock,reduced) {
    if(!record)return nothing;
    if(reduced)playing=false;
    const disabled=!action || reduced;
    if(replay.disabled!==disabled)replay.disabled=disabled;
    if(playing && start===null)start=clock;
    const progress=playing?Math.min(1,(clock-start)/2.8):1;
    if(progress===1)playing=false;
    return paintHistory(g,cam,network,sites,action?.kind,progress,top,bottom,dock);
  }
  function select(id) {
    if(!record)return;
    const group=current().groups.find(([p])=>p===id);
    if(!group)return;
    const row=current(), [,count,ticks]=group;
    pid=id;
    for(const bar of process.children)bar.setAttribute('aria-pressed',String(bar.value===String(id)));
    const name=plainName(pid,row.active.includes(pid)), full=processName(pid);
    get('summary').textContent=name+(name===full||name.endsWith(String(pid))?'':'（'+full+'）')+'　'+count+' タスク　CPU '+ms(ticks);
    sites=skyline(row,id,action);
    layer={paint,select,cycle};
    refresh();
  }
  function cycle() {
    if(!record)return;
    const {groups}=current();
    select(groups[(groups.findIndex(([p])=>p===pid)+1)%groups.length][0]);
  }
  function play() {
    start=null;
    playing=Boolean(action);
    refresh();
  }
  function present() {
    if(theater || !record || !available() || life.signal.aborted)return;
    const id=serial;
    const leave=()=>{
      theater=null;
      onTheater(false);
      if(id===serial && open() && available())watch.focus({preventScroll:true});
    };
    try {
      const selection=theaterSelection(current(),pid,action,sites);
      message('');
      onTheater(true);
      theater=openHistoryTheater(selection,motionAllowed,leave);
    } catch {
      leave();
      message('立体再生を開始できません。保存履歴はそのまま閲覧できます。',true);
    }
  }
  function chooseEvent(i) {
    if(!record)return;
    const row=current();
    action=row.events[i]??null;
    Array.from(event.children).forEach((bar,k)=>bar.setAttribute('aria-pressed',String(Boolean(action) && k===i)));
    const story=action && eventStory(action);
    headline(story?.picture??'check',story?.title??'復旧の記録はありません',
      (example?'見本（架空の記録）　':'')+'第'+row.number+'世代　起動から '+clock(row.at));
    // A PID is a local selection, never proof of identity across generations.
    const contains=id=>row.groups.some(([p])=>p===id);
    select(action?.tasks[0]??(contains(pid)?pid:contains(2)?2:row.groups[0][0]));
    play();
  }
  // Every length is a share of the longest recovery in the file, so two
  // saved points can be compared by eye.
  function eventBar(e,i) {
    const {picture,subject,time}=eventStory(e);
    const bar=node('button',undefined,'city-history-bar');
    bar.type='button';
    bar.title=eventName(e)+'　'+e.ns+' ns';
    bar.setAttribute('data-kind',e.kind);
    bar.style.setProperty('--share',Math.max(.02,e.ns/longest)*100+'%');
    const name=e.tasks.length?e.tasks.map(id=>plainName(id,true)).join('・'):subject;
    bar.append(mark(picture),node('span',name),node('i'),node('b',time));
    bar.addEventListener('click',()=>chooseEvent(i));
    return bar;
  }
  function processBar([id,,ticks],most,active) {
    const bar=node('button',undefined,'city-history-tower');
    bar.type='button';
    bar.value=String(id);
    bar.title=processName(id)+'　CPU '+ms(ticks);
    bar.style.setProperty('--share',ticks/most*100+'%');
    bar.append(node('i'),node('span',plainName(id,active)));
    bar.addEventListener('click',()=>select(id));
    return bar;
  }
  // One stop per saved point, on the same scale as the slider lying over it.
  function stop(row,i,{length}) {
    const place=node('li');
    place.style.setProperty('--place',String(length>1?i/(length-1):0));
    const marks=node('span');
    // The widest stories first; three pictures are all that fit over a dot.
    const kinds=[...new Set(row.events.map(e=>eventStory(e).picture))].slice(-3);
    marks.append(...kinds.map(mark));
    place.append(marks,node('i'),node('small',clock(row.at)));
    if(i%Math.ceil(length/8) && i!==length-1)place.setAttribute('data-quiet','');
    return place;
  }
  function choose(i) {
    if(!record || !Number.isInteger(i) || i<0 || i>=record.rows.length)return;
    index=i;
    const row=current();
    time.value=String(i);
    time.style.setProperty('--at',i/Math.max(1,record.rows.length-1)*100+'%');
    time.setAttribute('aria-valuetext','第'+row.number+'世代　起動から '+clock(row.at)+
      (row.events.length?'　復旧 '+row.events.length+' 件':''));
    Array.from(stops.children).forEach((s,k)=>s.setAttribute('data-now',String(k===i)));
    prev.disabled=i===0;
    next.disabled=i===record.rows.length-1;
    const most=Math.max(1,...row.groups.map(g=>g[2]));
    process.replaceChildren(...row.groups.toSorted((a,b)=>b[2]-a[2] || a[0]-b[0])
      .map(g=>processBar(g,most,row.active.includes(g[0]))));
    event.replaceChildren(...(row.events.length?row.events.map(eventBar):
      [node('p','この時点までに、復旧の記録はありません。')]));
    chooseEvent(row.events.length-1);
  }
  async function load(selected,invented=false) {
    if(!selected || !available() || life.signal.aborted)return;
    show();
    clear();
    refresh();
    const id=serial;
    const valid=()=>serial===id && open() && !life.signal.aborted && available();
    if(!selected.size || selected.size>maxHistoryBytes) {
      message('256 KiB 以内の空でない復旧履歴を選んでください。',true);
      return;
    }
    message('復旧履歴を照合しています…');
    try {
      const bytes=new Uint8Array(await selected.arrayBuffer());
      if(!valid())return;
      pending=parseHistory(bytes);
    } catch {
      if(valid())message(malformed,true);
      return;
    }
    selected=null;
    let ok=false;
    try { ok=await prepare(valid); } catch { /* no file or runtime details in the UI */ }
    if(!valid())return;
    if(!ok) {
      pending=null;
      message('電脳中枢を開けません。街のデータを確認してください。',true);
      return;
    }
    record=pending;
    pending=null;
    example=invented;
    longest=Math.max(1,...record.rows.flatMap(row=>row.events.map(e=>e.ns)));
    sample.hidden=steps.hidden=true;
    watch.hidden=false;
    message('');
    deck.hidden=false;
    watch.disabled=false;
    description=canvas.getAttribute('aria-description');
    canvas.removeAttribute('aria-description');
    canvas.setAttribute('aria-label','保存履歴。左右キーで保存時点を移動、塔を押して選択、Esc で閉じます');
    stops.replaceChildren(...record.rows.map(stop));
    time.max=String(record.rows.length-1);
    time.disabled=record.rows.length===1;
    choose(record.rows.length-1);
    bounds();
    focus();
  }
  function togglePanel() {
    if(open())close(true);
    else if(available())show();
  }
  // A back/forward cache entry can outlive navigation away from Dawn.
  listen(map.ownerDocument.defaultView,'pagehide',()=>close());
  listen(toggle,'click',togglePanel);
  listen(get('import'),'click',()=>file.click());
  listen(file,'change',()=>{
    const selected=file.files[0];
    file.value='';
    if(open())void load(selected);
  });
  listen(sample,'click',async()=>{
    const id=serial;
    try {
      const {sampleHistory}=await import('./history-sample.mjs');
      if(id===serial && open())await load(sampleHistory(),true);
    } catch { if(id===serial && open())message('見本を開けません。通信を確かめて、もう一度押してください。',true); }
  });
  listen(prev,'click',()=>choose(index-1));
  listen(next,'click',()=>choose(index+1));
  listen(time,'input',()=>choose(Number(time.value)));
  listen(replay,'click',play);
  listen(watch,'click',present);
  listen(map,'keydown',e=>{
    if(e.isComposing || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey)return;
    const key=e.key.toLowerCase();
    if(key==='escape' && open())close(true);
    else if(key==='r' && !e.target.closest('select,input')) {
      if(!e.repeat)togglePanel();
    } else if(record && e.target===canvas) {
      if(key==='arrowleft' || key==='[')choose(index-1);
      else if(key==='arrowright' || key===']')choose(index+1);
      else if(key==='enter') { if(!e.repeat && !replay.disabled)play(); }
      else if(key==='home' || key==='0')return;
      else if(key==='pageup'||key==='pagedown')choose(key==='pageup'?0:record.rows.length-1);
      else if(!/^[123]$/.test(key))return;
    } else return;
    e.preventDefault();
    e.stopPropagation();
  },true);
  return {load,close,get presenting(){return Boolean(theater);},
    get layer(){return layer;},get name(){return example?'見本（架空の記録）':record?.name;},
    destroy(){close();life.abort();observer.disconnect();}};
}
