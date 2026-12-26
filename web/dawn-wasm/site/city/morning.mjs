// An archive is a view over recorded evidence. A file picker never runs an
// experiment, imports code, grants a permission, or changes a boot choice.
import { comparison } from '../dawn-parts.mjs';
import { morningEdition } from './morning-edition.mjs';
import { checkMorning } from './morning-model.mjs';
import { showMorning } from './morning-view.mjs';
import { packerEdition } from './packer-edition.mjs';
import { checkPacker, showPacker } from './packer.mjs';

function picker() {
  const input=document.createElement('input');
  input.type='file';
  input.accept='.json,application/json';
  input.hidden=true;
  input.id='morning-file';
  return input;
}

export const reportShelf='kagiroi.dawn.morning.v2';

// The directory has every checked destination. Only the neighbourhood
// around the landing needs coordinates in the current flight.
export function cityDestinations(local,packer,record,compiled=[]) {
  return [...(local?[local]:[]),...(packer?.inventions??[]),...compiled,...(record?.inventions??[])]
    .map(({id,kind,generation})=>({id,kind,generation}));
}

// An executed, still-selected ancestor can have a workshop. Failed
// experiments remain readable but cannot create a building or persist
// one past a rollback. No coordinates or program bytes enter the map.
export function compilerSites(state) {
  if (!state?.ready || !state.depth) return [];
  const choices=state.rows.filter(row=>row.state==='selected');
  if (choices.length!==state.depth || choices.at(-1)?.evidence.winner!==state.id) return [];
  return choices.map(({evidence},i)=>({kind:'compiler',id:evidence.winner,generation:i+1})).reverse();
}

// Keep the drawing board and factory in the city. Landing on an older
// discovery via its report brings its neighbourhood back into view.
export function cityBuildings(local,packer,record,destination,compiled=[]) {
  const all=cityDestinations(local,packer,record,compiled);
  const at=Number(Boolean(local))+(packer?.inventions?.length??0);
  const fixed=all.slice(0,at),history=all.slice(at);
  const size=12-fixed.length;
  if (size<1) return [];
  const requested=destination?history.findIndex(i=>i.id===destination):-1;
  const start=requested<size?0:Math.min(requested,history.length-size);
  return [...fixed,...history.slice(start,start+size)];
}

export function mountMorning({signal,writable,onChange,land,meeting,drawing,recovery,device,calculations}) {
  let record=null, packer=null, localBuilding=null, revision=0, serial=0, buildings=[];
  let compiled=compilerSites(calculations?.state());
  let original,current,saved,broken=false;
  const dialog=document.createElement('dialog'), input=picker();
  dialog.className='morning';
  dialog.setAttribute('aria-label','朝の開発報告');
  dialog.tabIndex=-1;
  const link=document.getElementById('morning-link'), openButton=document.getElementById('city-morning');
  const alert=document.createElement('p'), page=document.createElement('div');
  alert.setAttribute('role','alert');
  alert.hidden=true;
  dialog.append(alert,page,input);
  document.body.append(dialog);
  // Set while the report stands over a desktop: closing it goes back there,
  // following it into the city does not.
  let leave=null;
  const close=()=>{serial++;leave=null;dialog.close();};
  const dismiss=()=>{const back=leave;close();back?.();};
  // The report itself takes the focus, not the first of its keys.
  const open=()=>{if (!dialog.open) dialog.showModal();dialog.focus({preventScroll:true});};
  function update(destination) {
    buildings=cityBuildings(localBuilding,packer,record,destination,compiled);
    onChange(buildings,cityDestinations(localBuilding,packer,record,compiled));
  }
  calculations?.observe(()=>{
    const next=compilerSites(calculations.state());
    if (next.length===compiled.length && next.every((v,i)=>v.id===compiled[i].id)) return;
    compiled=next;
    update();
  },signal);
  function reveal(id) {
    if(!buildings.some(b=>b.id===id) &&
      (record?.inventions.some(b=>b.id===id) || compiled.some(b=>b.id===id))) update(id);
    return buildings.some(b=>b.id===id);
  }
  function fly(id) {
    if(!reveal(id))return;
    close();
    land(id);
  }
  function notice(text) {
    alert.hidden=false;
    alert.textContent=text;
    dialog.scrollTop=0;
  }
  function remember(value) {
    try {
      if (!writable() || saved===undefined || saved!==localStorage.getItem(reportShelf)) throw Error();
      if (value===null) localStorage.removeItem(reportShelf);
      else localStorage.setItem(reportShelf,value);
    } catch {
      notice('別のタブでの変更または保存先を確認してください。起動時の設定は変えていません。');
      return;
    }
    saved=value;
    broken=false;
    if (!saved) install(original,morningEdition);
    report();
    notice(saved?'次の起動でもこの端末の保存記録を再照合します。':'同梱の朝報に戻しました。');
  }
  function factory(index,back) {
    if (signal.aborted || !packer) return;
    alert.hidden=true;
    showPacker(page,packer,{index,close:dismiss,land:fly,back:()=>report(back)});
    dialog.setAttribute('aria-label','組立工房');
    open();
    dialog.scrollTop=0;
  }
  function report(index) {
    if (signal.aborted || !record) return;
    alert.hidden=true;
    dialog.setAttribute('aria-label','朝の開発報告');
    showMorning(page,record,{index,close:dismiss,device,comparison,meet:()=>{close();meeting();},
      compiler:calculations?.state().rows.length ? ()=>{close();calculations.read();} : null,
      packer:packer?()=>factory(undefined,Number(page.querySelector('[aria-current=true]').dataset.event)):null,
      label:record.id===morningEdition.digest?'実ゲストの保存記録':
        (saved===current?'この端末に保存':'このタブで開いた記録')+' ・ 出所未確認',
      remember:writable() && saved!==undefined && saved!==current && record.id!==morningEdition.digest?
        ()=>remember(current):null,
      forget:writable() && saved!=null?()=>remember(null):null,
      reset:record.id!==morningEdition.digest && current!==saved?()=>{install(original,morningEdition);report();}:null,
      useCircuit:event=>{close();recovery(event);},
      open:()=>input.click(),onFly:fly,hasBuilding:id=>record.inventions.some(b=>b.id===id)});
    open();
    if (broken) notice('保存した朝報の再照合に失敗しました。起動時は同梱の記録を使います。');
    dialog.scrollTop=0;
  }
  function install(next,value) {
    record=next;
    current=JSON.stringify({digest:value.digest,content:value.content});
    openButton.disabled=false;
    link.hidden=false;
    link.textContent='朝報 ・ 第'+record.data.report.at(-1).generation+'世代';
    update();
  }
  const ready=Promise.all([checkMorning(morningEdition),checkPacker(packerEdition).catch(()=>null)]).then(async([next,s3])=>{
    if (signal.aborted) return;
    packer=s3;
    original=next;
    try {
      saved=localStorage.getItem(reportShelf);
      if (saved!==null) {
        if (saved.length>2097152) throw Error();
        const value=JSON.parse(saved), archive=await checkMorning(value);
        if (!signal.aborted) install(archive,value);
        return;
      }
    } catch {broken=saved!=null;}
    if (!signal.aborted) install(next,morningEdition);
  }).catch(()=>{
    openButton.textContent='朝報の照合失敗';
  });
  input.onchange=async()=>{
    const file=input.files[0];
    input.value='';
    if (!file) return;
    const request=++serial;
    try {
      if (!file.size || file.size>2097152) throw Error();
      const value=JSON.parse(await file.text()), next=await checkMorning(value);
      if (signal.aborted || request!==serial || !dialog.open) return;
      install(next,value);
      report();
    } catch {
      if (signal.aborted || request!==serial || !dialog.open) return;
      notice('報告を変更できません。2 MiB 以下の morning.json でソースと計測の組を確認してください。');
    }
  };
  dialog.addEventListener('cancel',event=>{
    serial++;
    // The file picker inside the report is cancelled on its own.
    if (event.target!==dialog) return;
    event.preventDefault();
    dismiss();
  },{signal});
  signal.addEventListener('abort',()=>{
    link.hidden=true;
    close();
    dialog.remove();
  },{once:true});
  return {
    reveal,getRecord:()=>record,
    show:async(back=null)=>{
      const request=++serial;
      await ready;
      if (request!==serial) return;
      leave=back;
      report();
    },
    read(item) {
      if (item.kind==='cad') return drawing();
      if (item.kind==='compiler' && compiled.some(site=>site.id===item.id))
        return calculations.read(item.id);
      if (item.kind==='packer') {
        const found=packer?.inventions.find(t=>t.id===item.id);
        if (found) factory(found.index);
        return;
      }
      const trial=record?.inventions.find(t=>t.id===item.id);
      if (trial) report(trial.index);
    },
    // mountCad calls this with verified bytecode, never a file, name or plan.
    installed(code,version) {
      const stamp=++revision;
      if (localBuilding) {localBuilding=null;update();}
      if (!code) return;
      const bytes=Uint8Array.from(code.match(/../g),h=>parseInt(h,16));
      crypto.subtle.digest('SHA-256',bytes).then(hash=>{
        if (signal.aborted || revision!==stamp) return;
        const id=Array.from(new Uint8Array(hash),x=>x.toString(16).padStart(2,'0')).join('');
        localBuilding={id,generation:version,kind:'cad'};
        update();
      });
    },
    close
  };
}
