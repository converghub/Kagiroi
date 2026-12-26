import { plainName } from './history.mjs';
import { chip } from './plates.mjs';

const {PI,min,max,sin,cos,abs,log1p,hypot}=Math;
const tau=2*PI;
const clamp=(x,a,b)=>min(b,max(a,x));
const addresses=new Map([[1,8],[2,6],[3,1],[4,5],[5,0],[4102,7]]);
const slots=[2,4,3,9,8,6,1,5,0,7];

// An annotated ring in the same world coordinates as the native nexus.
// These are visual positions, not measurements of routes or physical RAM.
// Keep service slots stable; every remaining group has an outer point and
// can move to a full tower on selection.
export function skyline(row,selected,event) {
  const scale=log1p(max(1,...row.groups.map(g=>g[2])));
  const ids=row.groups.map(([id])=>id);
  // Keep a slot when selection changes. With more than ten groups the
  // selected PID and every recorded fault must still get a full tower.
  const priority=new Set([selected,...(event?.tasks??[]),...addresses.keys(),...row.active,...ids]);
  const towers=new Set([...priority].filter(id=>ids.includes(id)).slice(0,10));
  const occupied=new Set([...towers].map(id=>addresses.get(id)));
  const free=slots.filter(i=>!occupied.has(i));
  let point=0;
  return row.groups.map(([id,,ticks])=>{
    const small=!towers.has(id);
    const slot=small?0:addresses.get(id)??free.shift();
    const a=small?tau*(point++)/(ids.length-10):tau*slot/10;
    const radius=small?1.34:1;
    return {id,small,slot,
      x:10.35*cos(a)*radius,y:-4.7*sin(a)*radius,z:9*sin(a)*radius,
      height:1.55+2.12*log1p(ticks)/scale,selected:id===selected,
      active:row.active.includes(id),affected:event?.kind==='vm'||Boolean(event?.tasks.includes(id))};
  });
}

function stroke(g,pts,color,width=1,fill=null) {
  if(pts.some(p=>!p))return;
  g.beginPath();
  for(const [i,p] of pts.entries()) i?g.lineTo(p.x,p.y):g.moveTo(p.x,p.y);
  if(fill) {g.closePath();g.fillStyle=fill;g.fill();}
  g.lineWidth=width;
  g.strokeStyle=color;
  g.stroke();
}

function disk(g,p,r,color) {
  g.fillStyle=color;
  g.beginPath();
  g.arc(p.x,p.y,r,0,tau);
  g.fill();
}

function pearl(g,p,r,tint) {
  const bloom=g.createRadialGradient(p.x,p.y,0,p.x,p.y,r*3);
  bloom.addColorStop(0,tint+'dc');
  bloom.addColorStop(.35,tint+'50');
  bloom.addColorStop(1,tint+'00');
  disk(g,p,r*3,bloom);
  const light=g.createRadialGradient(p.x-.32*r,p.y-.42*r,.06*r,p.x,p.y,r);
  light.addColorStop(0,'#ffffff');
  light.addColorStop(.42,tint);
  light.addColorStop(.87,'#14518a');
  light.addColorStop(1,tint);
  disk(g,p,r,light);
}

// The replay clock is illustrative. Never infer a crash from a missing
// sample, nor dismantle guest towers on a supervisor-only event.
export function fragment(t) {
  const u=clamp(t<.3?t/.3:(1-t)/.7,0,1);
  return u*u*(3-2*u);
}
function tower(g,cam,site,progress) {
  const {mid,x,y,z,height,selected,active,slot,affected}=site;
  const tint=selected?'#ffd28b':active?'#aaffcf':'#74eaff';
  const scatter=affected?fragment(progress):0;
  const base=y-height*.5;
  const rise=height*(1-.94*scatter);
  const world=(a,h,k=1)=>cam.project([x+.64*k*cos(a),base+rise*h,z+.64*k*sin(a)]);
  const roof=cam.project([x,base+rise,z]);
  if(!roof || mid.scale>150)return;
  const edge=selected?'#fff1bd':'#b7f8ff';
  const width=clamp(mid.scale*.045,.65,1.5);
  const floor=[],top=[];
  for(let i=0;i<6;i++) {
    floor.push(world(i*tau/6,0));
    top.push(world(i*tau/6,1,.78));
  }
  if(floor.some(p=>!p)||top.some(p=>!p))return;
  // Hide back faces by drawing the nearest three panels last.
  const order=[0,1,2,3,4,5].sort((a,b)=>floor[b].depth-floor[a].depth);
  for(const i of order) {
    const j=(i+1)%6;
    stroke(g,[floor[i],floor[j],top[j],top[i]],tint+'8a',width,
      i%2?'#073667e5':'#061a3bef');
  }
  for(let i=1;i<=3;i++) {
    const h=i*.25;
    const cap=top.map((_,k)=>world(k*tau/6,h,1-.22*h));
    stroke(g,[...cap,cap[0]],tint+'af',width*.82);
  }
  stroke(g,top,edge,width,tint+'af');
  if(scatter>.005) {
    for(let j=0;j<15;j++) {
      const a=slot+j*2.4+scatter*.9;
      const d=.35+scatter*(1.45+(j%4)*.58);
      const drop=height*(j/15)*(1-scatter)+sin(a*4.7)*scatter;
      const p=cam.project([x+cos(a)*d,base+drop,z+sin(a)*d]);
      if(p)disk(g,p,clamp(p.scale*.064,1,3),j%2?tint:'#fff3bd');
    }
  }
  const radius=clamp(mid.scale*(selected?.38:.27),selected?6:3.5,14);
  pearl(g,roof,radius,tint);
  return {x:roof.x,y:roof.y,radius,tint,id:site.id,mid,selected,active};
}

function supervisor(g,cam,[x,y,z,r],kind,t) {
  const gap=fragment(t);
  const radius=r*(1.14+.23*gap);
  const angle=t*tau;
  const point=a=>cam.project([x+radius*cos(a),y+radius*.79*sin(a),z+radius*.52*sin(a)]);
  const path=Array.from({length:65},(_,i)=>point(angle+i/64*tau*(1-.66*gap)));
  const tint=kind==='attached'?'#92ffde':'#ffe0a6';
  stroke(g,path,tint+'5a',5);
  stroke(g,path,tint,1.3);
  if(path[0])pearl(g,path[0],4.5,tint);
  if(gap && path[64])pearl(g,path[64],4.5,tint);
}

function captions(g,cam,targets,top,bottom,dock) {
  const labels=[];
  const limit=cam.width<500?3:cam.width<880?5:10;
  g.font='600 '+(cam.width<500?11:12)+'px system-ui';
  g.textBaseline='middle';
  g.textAlign='left';
  for(const p of targets.slice().sort((a,b)=>Number(b.selected)-Number(a.selected))) {
    if(labels.length===limit)break;
    const name=plainName(p.id,p.active);
    const w=g.measureText(name).width+29, h=23;
    const side=p.x<cam.width/2?-1:1;
    for(const s of [side,-side]) {
      const x=s===1?p.x+14+p.radius:p.x-14-p.radius-w;
      const y=p.y-h-5;
      if(x<6 || x+w>cam.width-6 || y<top || y+h>cam.height-bottom)continue;
      if(dock && x<dock.right && y+h>dock.top)continue;
      if(labels.some(l=>x<l.x+l.w+5 && l.x<x+w+5 && abs(l.y-y)<h+4))continue;
      if(targets.some(q=>q!==p && max(q.x,q.mid.x)>x-10 && min(q.x,q.mid.x)<x+w+10 &&
         max(q.y,q.mid.y)>y-10 && min(q.y,q.mid.y)<y+h+10))continue;
      stroke(g,[p,{x:s===1?x:x+w,y:y+h/2}],p.tint);
      chip(g,x,y,w,h,name,p.selected?'mark':'live',{strong:p.selected});
      labels.push({x,y,w,id:p.id});
      break;
    }
  }
  return labels;
}

export function paintHistory(g,cam,network,sites,kind,progress,top,bottom,dock=null) {
  const [cx,cy,cz]=network.center;
  const visible=[];
  for(const site of sites) {
    const x=cx+site.x,y=cy+site.y,z=cz+site.z;
    const mid=cam.project([x,y,z]);
    if(!mid || mid.x < -36 || mid.x>cam.width+36 || mid.y < -65 || mid.y>cam.height+65) continue;
    visible.push({...site,x,y,z,mid});
  }
  const targets=[];
  g.save();
  g.lineJoin='round';
  if(kind==='attached' || kind==='worker')supervisor(g,cam,network.center,kind,progress);
  for(const site of visible.sort((a,b)=>b.mid.depth-a.mid.depth)) {
    if(site.small) {
      const gain=site.affected?1-.91*fragment(progress):1;
      disk(g,site.mid,clamp(site.mid.scale*.085,1.25,4)*gain,site.active?'#aaffcf':'#aeecffcc');
      continue;
    }
    const p=tower(g,cam,site,progress);
    if(p)targets.unshift(p);
  }
  const labels=captions(g,cam,targets,top,bottom,dock);
  g.restore();
  return (x,y)=>{
    if(y<top || y>cam.height-bottom || (dock && x<dock.right && y>dock.top))return null;
    const name=labels.find(l=>x>=l.x && x<=l.x+l.w && y>=l.y && y<=l.y+23);
    if(name)return {pid:name.id};
    let distance=Infinity, id;
    for(const p of targets) {
      const d=min(hypot(x-p.x,y-p.y),hypot(x-p.mid.x,y-p.mid.y));
      if(d<distance && d<max(19,p.radius*1.9)) { distance=d;id=p.id; }
    }
    return id===undefined?null:{pid:id};
  };
}
