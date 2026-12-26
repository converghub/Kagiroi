import { road, follows, shortName, clamp, drawChanges } from './ink-world.mjs';
import { districts } from './ink-atlas.mjs';
import { chip } from './plates.mjs';

const {PI,cos,sin,hypot,min,max,floor}=Math;
const tau=PI*2;

function flare(g,x,y,r,color,power=1) {
  if (r<.55) return;
  const light=g.createRadialGradient(x,y,0,x,y,r);
  light.addColorStop(0,color);
  light.addColorStop(.23,color+'85');
  light.addColorStop(1,color+'00');
  g.fillStyle=light;
  g.globalAlpha=power;
  g.fillRect(x-r,y-r,2*r,2*r);
  g.globalAlpha=1;
}
function arc(g,x,y,r,width,color,a=0,b=tau) {
  g.beginPath();g.arc(x,y,r,a,b);
  g.strokeStyle=color;g.lineWidth=width;g.stroke();
}
function segment(g,a,b,color,width) {
  g.beginPath();g.moveTo(a.x,a.y);g.lineTo(b.x,b.y);
  g.strokeStyle=color;g.lineWidth=width;g.stroke();
}

// Transfer::outside in the native Strata.hpp, sampled at both ends
// and at the exact apex by C++. These moving lights are illustrative.
// Only the count and its one-shot pulse below refer to measured activity.
function route(cam,v,t) {
  const bend=sin(PI*t);
  return cam.project([0,1,2].map(i=>v[i]*(1-t)+v[i+3]*t+v[i+6]*bend));
}

export function referenceTraffic(g,cam,network,time) {
  const {width:w,height:h,project}=cam;
  const small=w<590 || h<412;
  const center=project(network.center);
  g.save();
  g.globalCompositeOperation='lighter';
  if(center) {
    const r=center.scale*network.center[3];
    if(r<max(w,h))flare(g,center.x,center.y,1.8*r,'#15a8ff',.25);
  }
  // Each visible lane has its own period and extent. No network I/O occurs.
  for(let i=0;i<network.transfers.length;i+=small?4:2) {
    const v=network.transfers[i],clock=(time-v[9])/v[10],age=(clock-floor(clock))*v[10];
    if(age<v[10]-v[11]) continue;
    const u=1-(v[10]-age)/v[11],p=route(cam,v,u);
    if(!p||p.x<-12||p.y<-12||p.x>w+12||p.y>h+12)continue;
    const a=route(cam,v,max(0,u-.04)),b=route(cam,v,min(1,u+.04));
    const cyan=i%5===0,ink=cyan?'#4efffd':'#ff631b';
    const size=clamp(.067*p.scale,.87,3.2);
    if(a&&b&&hypot(a.x-b.x,a.y-b.y)<w*.26) {
      segment(g,a,b,ink+'56',.76*size);
      segment(g,a,p,ink+'36',size*1.91);
    }
    flare(g,p.x,p.y,6.2*size,ink,.9);
    arc(g,p.x,p.y,size*.46,size,'#fff3b7');
  }
  g.restore();
}

export function signals(g,cam,network,state,time,hover,flashes,scene) {
  const {width:w,height:h,project}=cam;
  const small=w<590 || h<412;
  const center=project(network.center), nearby=scene==='nexus';
  const hits=[],boxes=[],roads=[];
  g.save();
  g.globalCompositeOperation='source-over';
  const top=small?40:70,bottom=h-(small?49:81);
  if(!state.recorded && state.adopted) {
    const p=project(network.stations[1]);
    const from=p&&p.x>0&&p.y>0&&p.x<w&&p.y<h?p:center??{x:w/2,y:h/2};
    let y=top+5;
    for(const peer of state.peers.slice(0,small?1:3)) {
      const title=shortName(peer.name);
      g.font='500 12px system-ui';
      const size=min(w*.45,g.measureText(title).width+31);
      const tag={x:w-size-14,y,w:size,h:24,title};
      const line=road(g,from,{x:tag.x-20,y:y+12},time);
      chip(g,tag.x,tag.y,tag.w,tag.h,title,'ok');
      boxes.push({...tag,x:tag.x-33,w:size+33,road:peer.id});
      roads.push({id:peer.id,line});
      y+=30;
    }
  }
  const badges=[];
  const points=[network.center,...network.stations];
  const labels=[];
  for(const [id,coords] of points.entries()) {
    const site=districts[id],p=project(coords);
    if(!p || p.x<-32 || p.x>w+32 || p.y<-64 || p.y>h+48)continue;
    const count=state.counts[id]??0;
    const selected=state.selected===id || hover===id;
    const lit=id===2&&state.adopted&&!state.recorded;
    const tint=selected?'#ffd28a':lit?'#67ffca':'#79eaff';
    const tone=selected?'mark':lit?'ok':'live';
    const radius=p.scale*(id?5.52:network.center[3]);
    if (id===2) drawChanges(g,state,p,radius);
    const age=time-flashes[id];
    if(count>0 && age>=0 && age<.73 && !state.recorded) {
      arc(g,p.x,p.y,max(12,radius*(.82+.54*age)),1.3,tint+'95');
    }
    if(id!==0 && (selected||lit)) {
      const xs=[...coords];
      for(const ring of (lit?[1,1.17,1.37]:[1.08])) {
        g.beginPath();
        for(let k=0;k<=64;k++){
          const theta=tau*k/64;
          const pt=project([xs[0]+ring*5.53*cos(theta),xs[1]+.25,xs[2]+ring*5.53*sin(theta)]);
          if(pt) g.lineTo(pt.x,pt.y);
        }
        g.strokeStyle=tint;g.lineWidth=lit?1.9:1.2;g.stroke();
      }
    }
    hits.push({id,...p,r:max(14,radius)});
    if(!nearby && !selected)continue;
    const mark=project([coords[0],coords[1]+(id?5.54:0),coords[2]]);
    if(!mark || mark.x<14 || mark.x>w-14 || mark.y<top || mark.y>bottom)continue;
    const r=id?clamp(mark.scale*2.26,small?9:12,small?17:27):radius;
    // Far out the numbers would pile up on one another.
    if(id && (selected || mark.scale*22>(small?44:76)))badges.push({id,mark,tint,r});
    const members=state.recorded?[]:state.residents.filter(r=>r.district===id);
    const title=site.name+(count?' · '+count.toLocaleString('ja-JP'):'')+(members.length?'  '+shortName(members[0].name):'');
    if(count || selected || members.length || lit)
      labels.push({id,title,tint,tone,selected,p:mark,r,score:selected?1e6:lit?1e5:members.length?1e4:count});
  }
  const clear=[];
  const pick=state.paintLandmarks?.(g,cam,state,time,hover,network,boxes,clear);
  const reserved=clear.concat(boxes.filter(b=>b.invention));
  const covered=(x,y,w,h)=>reserved.some(b=>x<b.x+b.width+3 && x+w>b.x-3 && y<b.y+b.height+3 && y+h>b.y-3);
  for(const {id,mark,tint,r} of badges) {
    if(!covered(mark.x-r,mark.y-r,r*2,r*2)) {
      const {x,y}=mark;
      g.fillStyle='#021127ab';g.beginPath();g.arc(x,y,r,0,tau);g.fill();
      arc(g,x,y,r,.96,tint);arc(g,x,y,r+3,.72,tint+'a0',time*.26,time*.26+4.84);
      g.fillStyle=tint; g.font='500 '+Math.round(r*.96)+'px ui-monospace,monospace';
      g.textAlign='center';g.textBaseline='middle';g.fillText(String(id).padStart(2,'0'),x,y+.7);
      hits.push({id,...mark,r:r+5});
    }
  }
  g.font='500 '+(small?10:12)+'px system-ui';
  const limit=(small?2:4)+boxes.length;
  for(const {id,title,tint,tone,selected,p,r} of labels.sort((a,b)=>b.score-a.score)) {
    if(boxes.length>=limit)break;
    const width=min(w-24,g.measureText(title).width+29),height=small?19:24;
    for(const sign of [-1,1]){
      const x=clamp(p.x-width/2,12,w-12-width), y=sign===-1?p.y-r-height-9:p.y+r+10;
      if(y+height>h*.52 && y<h*.86 && x+width>w*.36 && x<w*.79)continue;
      if(y<top || y+height>bottom || covered(x,y,width,height) || boxes.some(b=>x<b.x+b.w+4&&x+width>b.x-4&&y<b.y+b.h+3&&y+height>b.y-3))continue;
      const box={id,x,y,w:width,h:height};
      segment(g,{x:p.x,y:p.y+sign*r},{x:x+width/2,y:y+(sign<0?height:0)},tint,.8);
      chip(g,x,y,width,height,title,tone,{strong:selected});boxes.push(box);
      break;
    }
  }
  g.restore();
  hits.sort((a,b)=>a.depth-b.depth);
  return (x,y)=>boxes.find(b=>x>=b.x&&x<=b.x+b.w&&y>=b.y-4&&y<=b.y+b.h+4)
    ?? pick?.(x,y) ?? hits.find(p=>hypot(x-p.x,y-p.y)<=p.r)
    ?? roads.map(r=>follows(r.line,x,y)?{road:r.id}:null).find(Boolean);
}
