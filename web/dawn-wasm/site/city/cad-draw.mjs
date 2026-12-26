import { plate } from '../look.mjs';
import { shapes } from './cad-program.mjs';

// The inks of a revision, for a dark and for a light sheet.
const inks={dark:['#ff4f57','#4cacff','#42d1a3','#ffad38'],light:['#c8202a','#1c62c4','#0d7a56','#a45c00']};
const radians=Math.PI/180;
const format=new Intl.NumberFormat('ja-JP',{maximumFractionDigits:6,useGrouping:false});
const describe=({kind,points,layer})=>{
  const [x,y,u,v,w]=points.map(n=>format.format(n));
  const shape=shapes[Math.log2(kind)];
  const end=kind===2?'R'+u:kind===4?'R'+u+'  '+v+'° → '+w+'°':'→ ('+u+', '+v+')';
  return layer+' ／ '+shape+'  ('+x+', '+y+') '+end;
};
function movement(old,current,unit) {
  const [dx,dy,du,dv,dw]=current.points.map((n,i)=>Math.round((n-old.points[i])*1e6)/1e6);
  const change=[];
  const signed=n=>(n>0?'+':'')+format.format(n);
  if(old.layer!==current.layer) change.push('レイヤ変更');
  if(old.kind===1 && (dx!==du || dy!==dv)) change.push('端点変更');
  else {
    if(dx) change.push('X '+signed(dx)+' '+unit);
    if(dy) change.push('Y '+signed(dy)+' '+unit);
  }
  if(old.kind!==1 && du) change.push('半径 '+signed(du)+' '+unit);
  if(old.kind===4 && (dv || dw)) change.push('角度変更');
  return change.join(' ／ ');
}

function bounds({kind,points:[x,y,u,v,w]}) {
  if(kind===2) return [x-u,y-u,x+u,y+u];
  if(kind!==4) return [x,y,u,v];
  const angles=[v,w,...[0,90,180,270].filter(a=>(a-v+360)%360<=(w-v+360)%360)];
  const xs=angles.map(a=>x+u*Math.cos(a*radians)), ys=angles.map(a=>y+u*Math.sin(a*radians));
  return [Math.min(...xs),Math.min(...ys),Math.max(...xs),Math.max(...ys)];
}

function frame(parts) {
  if(!parts.length) return {x:0,y:0,w:1,h:1};
  let left=Infinity,bottom=Infinity,right=-Infinity,top=-Infinity;
  for(const part of parts) {
    const [x,y,u,v]=bounds(part);
    left=Math.min(left,x,u);right=Math.max(right,x,u);
    bottom=Math.min(bottom,y,v);top=Math.max(top,y,v);
  }
  return {x:(left+right)/2,y:(bottom+top)/2,w:right-left||0.000001,h:top-bottom||0.000001};
}

// Clip before asking the browser to dash a path. An off-screen edge can
// otherwise span billions of pixels after zooming into a tiny edit.
function edge(ctx,width,height,x,y,u,v) {
  let from=0,to=1;
  for(const [a,b,max] of [[x,u,width],[y,v,height]]) {
    if(a===b) {
      if(a< -4 || a>max+4) return;
    } else {
      const p=(-4-a)/(b-a), q=(max+4-a)/(b-a);
      from=Math.max(from,Math.min(p,q));to=Math.min(to,Math.max(p,q));
      if(to<from) return;
    }
  }
  ctx.moveTo(x+from*(u-x),y+from*(v-y));
  ctx.lineTo(x+to*(u-x),y+to*(v-y));
}

function curve(ctx,width,height,x,y,r,start,end) {
  const dx=width/2-x,dy=height/2-y;
  const extent=Math.hypot(width,height)/2+5;
  const distance=Math.hypot(dx,dy);
  if(Math.abs(distance-r)>extent) return;
  if(r<extent*2) {
    ctx.moveTo(x+r*Math.cos(start),y-r*Math.sin(start));
    ctx.arc(x,y,r,-start,-end,true);
    return;
  }
  // The visible interval lies inside the cone subtended by the bounding
  // circle of the viewport. Use chords with <= 1/4 CSS px deviation.
  const tau=Math.PI*2;
  const angle=Math.atan2(-dy,dx), half=Math.asin(Math.min(1,extent/distance));
  if(end<start) end+=tau;
  for(const offset of [0,tau,2*tau]) {
    const a=Math.max(start,angle+offset-half), b=Math.min(end,angle+offset+half);
    if(b<=a) continue;
    const steps=Math.ceil((b-a)*Math.sqrt(r/2));
    ctx.moveTo(x+r*Math.cos(a),y-r*Math.sin(a));
    for(let i=1;i<=steps;i++) {
      const t=a+(b-a)*i/steps;
      ctx.lineTo(x+r*Math.cos(t),y-r*Math.sin(t));
    }
  }
}

// Both versions always share the same model coordinates and viewport.
// Retain a wide, dashed footprint when an old edge is exactly under a new one.
export function drawCad(canvas,result,{mode='all',index=-1,zoom=1,dx=0,dy=0}={}) {
  const width=canvas.clientWidth, height=canvas.clientHeight;
  if(!width || !height) return;
  const density=Math.min(globalThis.devicePixelRatio||1,3);
  canvas.width=Math.round(width*density);canvas.height=Math.round(height*density);
  const ctx=canvas.getContext('2d');
  ctx.scale(density,density);
  const {same,removed,added,details}=result;
  const focus=details[index];
  const active=focus?[focus.old,focus.current].filter(Boolean):[];
  const extent=frame(focus?active:[...same,...removed,...added]);
  const scale=Math.min(width/extent.w,height/extent.h)*zoom*(focus ? .61 : .84);
  const X=x=>width/2+dx+(x-extent.x)*scale, Y=y=>height/2+dy-(y-extent.y)*scale;
  const unit=10**Math.floor(Math.log10(80/scale));
  const grid=unit*scale<22?unit*5:unit;
  const pitch=grid*scale;
  const palette=plate.light?inks.light:inks.dark;
  ctx.fillStyle=plate.well;
  ctx.fillRect(0,0,width,height);
  ctx.strokeStyle=plate.line;
  ctx.lineWidth=.5;
  ctx.beginPath();
  for(let x=X(0)%pitch;x<=width;x+=pitch){ctx.moveTo(x,0);ctx.lineTo(x,height);}
  for(let y=Y(0)%pitch;y<=height;y+=pitch){ctx.moveTo(0,y);ctx.lineTo(width,y);}
  ctx.stroke();
  ctx.lineCap='round';
  function paint(parts,style,selected=false) {
    if(!parts.length) return;
    ctx.globalAlpha=focus && !selected ? .34 : 1;
    ctx.lineWidth=style===1?1.3:style<0?3.8:2.5;
    ctx.strokeStyle=style===1?plate.soft:palette[Math.abs(style)-2];
    ctx.setLineDash(style<0?[6,7]:[]);
    let i=0;
    ctx.beginPath();
    for(const part of parts) {
      const {kind,points:[x,y,u,v,w]}=part;
      if(kind===1 || kind===8) {
        edge(ctx,width,height,X(x),Y(y),X(u),Y(v));
      } else {
        curve(ctx,width,height,X(x),Y(y),u*scale,kind===2?0:v*radians,kind===2?2*Math.PI:w*radians);
      }
      if(++i%500===0){ctx.stroke();ctx.beginPath();}
    }
    ctx.stroke();
  }
  if(mode==='all'||mode==='old'||mode==='new') paint(same,1);
  if(mode!=='new' && mode!=='add') paint(removed,removed[0]?.style);
  if(mode!=='old' && mode!=='remove') paint(added,added[0]?.style);
  if(focus) {
    ctx.globalAlpha=1;
    const [x,y]=[X(extent.x),Y(extent.y)];
    const w=extent.w*scale+24,h=extent.h*scale+24;
    ctx.lineWidth=1;
    ctx.strokeStyle=plate.mark;
    ctx.setLineDash([2,4]);
    ctx.strokeRect(x-w/2,y-h/2,w,h);
    for(const part of active) {
      if(mode==='old' && part===focus.current || mode==='new' && part===focus.old) continue;
      paint([part],part.style,true);
    }
  }
  ctx.globalAlpha=1;
  if(width>360) {
    const label=(grid<1e-6?grid.toExponential(1):format.format(grid))+' '+result.unit;
    ctx.font='11px ui-monospace,monospace';
    ctx.setLineDash([]);
    ctx.fillStyle=plate.ground;
    ctx.fillRect(0,height-24,pitch+ctx.measureText(label).width+38,24);
    ctx.fillStyle=ctx.strokeStyle=plate.ink;ctx.lineWidth=1;
    ctx.beginPath();
    ctx.moveTo(12,height-17);ctx.lineTo(12,height-10);ctx.lineTo(12+pitch,height-10);
    ctx.lineTo(12+pitch,height-17);ctx.stroke();
    ctx.fillText(label,22+pitch,height-8);
  }
}

function node(tag,text='',cls='') {
  const element=document.createElement(tag);
  element.textContent=text;element.className=cls;
  return element;
}
function button(label,fn,title=label) {
  const b=node('button',label);
  b.type='button';b.setAttribute('aria-label',title);b.onclick=fn;
  return b;
}

export function cadPreview(result,change,signal) {
  const box=node('div','','cad-trial');
  const canvas=node('canvas');
  canvas.setAttribute('role','img');
  canvas.setAttribute('aria-label','見本図面の比較');
  canvas.width=600;canvas.height=340;
  const labels=[];
  if(change!=='削除') labels.push('追加 '+result.added.length);
  if(change!=='追加') labels.push('削除 '+result.removed.length);
  labels.push('一致 '+result.same.length);
  box.append(canvas,node('small','見本　'+labels.join(' ／ ')));
  const observer=new ResizeObserver(()=>drawCad(canvas,result));
  observer.observe(canvas);
  signal.addEventListener('abort',()=>observer.disconnect(),{once:true});
  return box;
}

export function cadViewer(result,change,onFilter,signal) {
  const {same,added,removed,details,unit,omissions,omitted}=result;
  const box=node('div','','cad-result');
  const warning=omissions.map((items,i)=>items.length?
    (i?'今回':'前回')+'　'+items.slice(0,6).map(([type,n])=>type+' '+n).join('、')+(items.length>6?' ほか':''):'').filter(Boolean);
  if(warning.length) box.append(node('div','比較対象外あり　'+warning.join(' ／ '),'cad-warning'));
  const canvas=node('canvas');
  canvas.setAttribute('aria-label','図面の比較。'+(change==='差分'?'追加を実線、削除を破線':change==='追加'?'追加を実線':'削除を破線')+'で表示');
  canvas.setAttribute('role','img');
  const modes=node('div','','cad-modes');
  const count=node('span','一致 '+same.length);
  const edits=node('div','','cad-edits');
  const nav=node('div','','cad-controls');
  const summary=node('div','','cad-detail');
  summary.setAttribute('aria-live','polite');
  const jump=node('input');
  jump.type='number';jump.min='1';jump.max=String(details.length);jump.inputMode='numeric';
  jump.autocomplete='off';jump.placeholder='番号';jump.setAttribute('aria-label','差分番号');
  jump.onchange=()=>{
    const n=jump.valueAsNumber;
    if(Number.isInteger(n) && n>=1 && n<=details.length) {
      select('all');
      focus(n-1);
    } else jump.value='';
  };
  const state={mode:'all',index:-1,zoom:1,dx:0,dy:0};
  let queued=0, drag;
  function paint() {
    if(queued || signal.aborted) return;
    queued=requestAnimationFrame(()=>{queued=0;if(!signal.aborted) drawCad(canvas,result,state);});
  }
  function focus(index) {
    Object.assign(state,{index,dx:0,dy:0,zoom:1});
    const pair=details[index];
    jump.value=pair?String(index+1):'';
    summary.replaceChildren();
    if(pair) {
      summary.append(node('strong',(index+1)+' / '+details.length+
        (pair.old && pair.current?'　同じ ID '+pair.old.handle+' の変更候補　'+movement(pair.old,pair.current,unit):
          pair.old?'　削除':'　追加')));
      if(pair.old) summary.append(node('span','前回　'+describe(pair.old)));
      if(pair.current) summary.append(node('span','今回　'+describe(pair.current)));
    } else {
      summary.append(node('span',(!added.length && !removed.length?
        (same.length?'比較対象に差はありません。　':'条件に合う図形がありません。　'):'')+
        (unit==='mm'?'基準 mm':'単位未指定・同じ縮尺を仮定')+'　座標は小数6桁、同じ形でもレイヤが違えば別図形です。'+
        (omitted?'　依頼の範囲外 '+omitted+' 件。':'')));
    }
    paint();
  }
  function select(mode) {
    state.mode=mode;
    for(const b of box.querySelectorAll('[data-mode]')) b.setAttribute('aria-pressed',String(b.dataset.mode===mode));
    focus(-1);
  }
  const views=change==='差分'?[['old','前回'],['all','重ねる'],['new','今回']]:[['all','一致を含む']];
  if(change!=='削除') views.push(['add','追加 '+added.length]);
  if(change!=='追加') views.push(['remove','削除 '+removed.length]);
  for(const [mode,label] of views) {
    const b=button(label,()=>{
      select(mode);
      if(mode==='add' || mode==='remove') onFilter(mode==='add'?'追加':'削除');
    });
    b.dataset.mode=mode;
    if(mode==='add' || mode==='remove') {
      b.disabled=mode==='add'?!added.length:!removed.length;
      edits.append(b);
    } else modes.append(b);
  }
  edits.append(count);
  function move(step) {
    const n=state.index;
    if(state.mode!=='all') select('all');
    focus(n===-1 && step===-1?details.length-1:(n+step+details.length)%details.length);
  }
  function zoom(factor) {
    const next=Math.min(32,Math.max(.5,state.zoom*factor));
    state.dx*=next/state.zoom;state.dy*=next/state.zoom;state.zoom=next;
    paint();
  }
  const prev=button('‹',()=>move(-1),'前の差分'), next=button('次の差分 ›',()=>move(1),'次の差分');
  prev.disabled=next.disabled=!details.length;
  nav.append(prev,next);
  if(details.length>8) nav.append(jump);
  nav.append(button('全体',()=>select('all')),button('−',()=>zoom(.5),'縮小'),button('＋',()=>zoom(2),'拡大'));
  canvas.onpointerdown=e=>{
    if(e.button!==0 || !e.isPrimary) return;
    canvas.setPointerCapture(e.pointerId);
    drag={id:e.pointerId,x:e.clientX-state.dx,y:e.clientY-state.dy};
  };
  canvas.onpointermove=e=>{
    if(drag?.id!==e.pointerId) return;
    state.dx=e.clientX-drag.x;state.dy=e.clientY-drag.y;paint();
  };
  canvas.onlostpointercapture=()=>{drag=null;};
  const row=node('div','','cad-row');
  row.append(modes,edits,nav);
  box.append(row,canvas,summary);
  select('all');
  const observer=new ResizeObserver(paint);
  observer.observe(canvas);
  signal.addEventListener('abort',()=>{observer.disconnect();cancelAnimationFrame(queued);},{once:true});
  return box;
}
