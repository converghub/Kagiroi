// The owner supplies already checked, local adoptions. Nothing in this scene
// grants authority, interprets a program or increments an observation count.
import { districts } from './ink-atlas.mjs';
import { chip } from './plates.mjs';

const { cos, sin, atan2, PI, min, max, hypot } = Math;
const tau = PI*2;
const kinds = {
  receipt: [0, '受信塔', 2, '#ffd187', '#c23b12'],
  backup: [0, '退避蔵', 3, '#84efff', '#096b87'],
  compiler: [1, '計算工房', 3, '#92f5d6', '#086155'],
  codec: [3, '復元研究所', 3, '#fdca52', '#82350b'],
  repair: [5, '修復院', 2, '#8bffc4', '#006e61'],
  packer: [7, '組立工房', 3, '#ffab8a', '#9f2e12'],
  cad: [2, '製図館', 2, '#e0c1ff', '#70225e']
};

// Marks on the shoji use local facade coordinates. Each is legible in
// silhouette, even when two workshops share a colour or a district.
const marks = {
  receipt: [[-.60,.02],[-.14,-.39],[.58,.39]],
  backup: [[-.56,.30],[0,.57],[.56,.30],[0,.03],[-.56,.30],[-.56,-.16],[0,-.46],[.56,-.16],[.56,.30]],
  compiler: [[-.62,.42],[0,0],[-.62,-.42],[0,0],[.6,0],[.28,.32],[.6,0],[.28,-.32]],
  codec: [[-.59,-.39],[.30,.42],[.58,.07],[.02,-.49],[-.51,.06],[-.25,.41],[.58,-.42]],
  repair: [[-.66,0],[-.28,0],[-.13,.42],[.08,-.38],[.27,.06],[.64,.06]],
  packer: [[-.56,-.32],[-.56,.30],[0,.59],[.56,.30],[.56,-.32],[0,-.59],[-.56,-.32],[0,-.04],[.56,-.32]],
  cad: [[-.36,-.40],[-.36,.53],[.57,-.40],[-.36,-.40]]
};

export function inventions(entries) {
  if (!Array.isArray(entries) || entries.length>12) return [];
  const ids = new Set(), counts = new Map(), result = [];
  // Keep the older towers in place as new records are prepended.
  for (let i=entries.length-1;i>=0;i--) {
    const item=entries[i];
    if (!item || typeof item!=='object' || Array.isArray(item) ||
        Object.keys(item).length!==3 || !['generation','id','kind'].every(k=>Object.hasOwn(item,k))) return [];
    const {kind,id,generation}=item;
    if (typeof kind!=='string' || !Object.hasOwn(kinds,kind) ||
        typeof id!=='string' || !/^[0-9a-f]{64}$/.test(id) || ids.has(id) ||
        !Number.isInteger(generation) || generation<1 || generation>65535) return [];
    const [district,name,floors,glow,ink]=kinds[kind];
    const slot=counts.get(district) ?? 0;
    counts.set(district,slot+1);
    ids.add(id);
    result.push({id,kind,generation,district,slot,floors,glow,ink,title:name+' · 第'+generation+(kind==='cad'?'版':'世代')});
  }
  return result.reverse();
}

// Both night views share the exported stations. Ink has its own atlas.
// Sites grow around the fixed island on two sides, not in screen space.
export function foundation(item, network) {
  const {district,slot}=item;
  const site=districts[district];
  const center=network?.center;
  const [x,y,z]=network ? (district ? network.stations[district-1] : center) : [site.x,site.y,site.z];
  const front=network ? district ? atan2(center[0]-x,z-center[2]) : .14
    : ({0:-.041,1:-.35,2:-.584,3:.28,5:-.757,7:-.486})[district];
  const radius=network ? district ? 5.52 : center[3] : site.radius;
  const side=slot%2 ? 1 : -1;
  // Six pairs, separated by 30 degrees. Leave the central axis open.
  const theta=front+side*[1,-1,3,-3,5,-5][slot>>1]*PI/12;
  const r=radius+(district?1.85:2.72);
  const scale=(district ? .88 : 1.04)*(slot>=2?.70:1);
  const platform=y+(district ? .2 : network ? -2.1 : .5);
  const dx=side*cos(theta),dz=side*sin(theta);
  return { x:x+dx*r, y:platform, z:z+dz*r, scale, heading:atan2(-dx,dz),
    anchor:[x+dx*radius*.83,platform-.14,z+dz*radius*.83] };
}

export function landing(item, network) {
  const {x,y,z,scale,heading}=foundation(item,network);
  // Approach the ring from outside so a neighbouring roof cannot hide
  // the destination. Leave space for the crane on the right.
  const yaw=heading+(item.slot%2 ? .50 : -.50);
  return {x:x+2.1*scale*cos(yaw), y:y+3.25*scale, z:z+2.1*scale*sin(yaw),
    distance:13.26*scale, pitch:.31, yaw, half:.52, ...(network?{roll:0}:{})};
}

function path(g, points, fill, line, weight=1, close=true) {
  if (points.some(p=>!p)) return;
  g.beginPath();
  g.moveTo(points[0].x,points[0].y);
  for(let i=1;i<points.length;i++)g.lineTo(points[i].x,points[i].y);
  if(close)g.closePath();
  if(fill){g.fillStyle=fill;g.fill();}
  if(line){g.strokeStyle=line;g.lineWidth=weight;g.stroke();}
}

function flare(g,p,size,tint) {
  if(!p || size<1)return;
  const light=g.createRadialGradient(p.x,p.y,0,p.x,p.y,size);
  light.addColorStop(0,tint);
  light.addColorStop(.15,tint+'bb');
  light.addColorStop(1,tint+'00');
  g.fillStyle=light;
  g.fillRect(p.x-size,p.y-size,size*2,size*2);
}

// Six-sided lanterns with swept copper eaves. A ring is projected once,
// then shared by adjacent faces. Mullions and rafters stay in that plane.
function pavilion(g, cam, tower, night, time, active) {
  const {item,base,p,unit}=tower;
  const {scale,x,y,z,heading}=base;
  const {kind,glow,ink}=item;
  const accent=night?glow:ink;
  const detailed=unit>=11, close=unit>=22;
  const sides=6, phase=heading+.38;
  const directions=Array.from({length:sides},(_,i)=>[sin(phase+tau*i/sides),cos(phase+tau*i/sides)]);
  const at=(dx,h,dz)=>cam.project([x+scale*dx,y+scale*h,z+scale*dz]);
  const loop=(r,h)=>directions.map(([a,b])=>at(a*r,h,b*r));
  const trim=night?'#ffd483':'#d58a32';
  const frame=night?'#501e21':'#6e271a';
  const dark=night?'#040d25':'#2d2520';
  const wall=night?[glow,'#ffad52','#ffe8ac'] : ['#edbc73','#ffdca3','#fff0c9'];
  const tiles=night?['#13234b','#214875','#223458'] : ['#254a58','#386773','#233b4c'];
  const line=min(2,max(.66,unit*.032));
  const visible=directions.map(([a,b],i)=>{
    const [c,d]=directions[(i+1)%sides];
    return {i,value:(a+c)*(cam.eye[0]-x)+(b+d)*(cam.eye[2]-z)};
  }).sort((a,b)=>a.value-b.value);
  function band(lo,hi,colors,stroke=dark,under=false) {
    for(const {i,value} of visible) {
      if(value<=0 && !under) continue;
      const j=(i+1)%sides;
      path(g,[lo[i],lo[j],hi[j],hi[i]],typeof colors==='string'?colors:colors[i%colors.length],stroke,line);
    }
  }
  function stroke(a,b,color,width=1) {path(g,[a,b],null,color,width,false);}
  function point(a,b,f) {
    if(!a || !b)return null;
    return {x:a.x+(b.x-a.x)*f,y:a.y+(b.y-a.y)*f};
  }
  const start=cam.project(base.anchor);
  if(start && start.depth>1 && hypot(p.x-start.x,p.y-start.y)<cam.width*.7) {
    stroke(start,p,dark,unit*.18);
    stroke(start,p,trim,max(1,unit*.06));
    flare(g,start,unit*.23,glow);
  }
  // A tapered hull, band of light and the landing deck.
  const deck=loop(1.92,.16),keel=loop(.56,-.85),rim=loop(1.86,-.16);
  band(keel,rim,tiles,accent);
  band(rim,deck,frame,trim);
  path(g,deck,dark,accent,line);
  if(detailed)path(g,loop(1.62,.18),null,trim,line*.74);
  const floors=item.floors;
  const rise=({backup:1.24,compiler:1.34,packer:1.36,cad:1.49,codec:1.3})[kind]??1.7;
  let bottom=.21;
  for(let level=0;level<floors;level++) {
    const radius=1.12-level*.14+(kind==='cad'?.13:0);
    const h=bottom+rise;
    const lo=loop(radius,bottom), hi=loop(radius,h-.18);
    band(lo,hi,wall,frame);
    if(detailed)for(const {i,value} of visible) {
      if(value<=0)continue;
      const j=(i+1)%sides;
      stroke(lo[i],hi[i],frame,line*2);
      stroke(lo[j],hi[j],frame,line*2);
      const panes=close?5:3;
      for(let k=1;k<panes;k++)stroke(point(lo[i],lo[j],k/panes),point(hi[i],hi[j],k/panes),frame,line*.79);
      for(const k of [.11,.77,.89])stroke(point(lo[i],hi[i],k),point(lo[j],hi[j],k),frame,line);
      if(close) {
        const pane=(u,v)=>point(point(lo[i],lo[j],u),point(hi[i],hi[j],u),v);
        flare(g,pane(.5,.42),unit*.44,glow);
        if(level===floors-1 && value>=visible.at(-1).value*.66) {
          const crest=([a,b])=>pane(.5+a*.36,.44+b*.30);
          path(g,[[0,1],[1,0],[0,-1],[-1,0]].map(crest),night?dark:ink,trim,line);
          path(g,marks[kind].map(crest),null,night?glow:'#fff2bd',line*1.16,false);
        }
      }
    }
    const over=radius+.69;
    const fascia=loop(over,h), ridge=loop(level===floors-1?.24:radius*.77,h+.48);
    const valley=loop(over,h-.18);
    for(const {i} of visible) {
      const j=(i+1)%sides;
      const bend=point(valley[i],valley[j],.5);
      const eave=[fascia[i],bend,fascia[j]];
      path(g,[...eave,ridge[j],ridge[i]],tiles[i%3],dark,line);
      if(detailed) {
        const tiles=close?8:4;
        for(let rib=1;rib<tiles;rib++) {
          const k=rib/tiles;
          const tip=k<.5?point(fascia[i],bend,k*2):point(bend,fascia[j],k*2-1);
          stroke(tip,point(ridge[i],ridge[j],k),night?'#587695':'#7c9990',line*.62);
        }
      }
      path(g,eave,null,frame,line*3,false);
      path(g,eave,null,trim,line*1.4,false);
      stroke(fascia[i],ridge[i],trim,line);
      if(night && detailed)flare(g,fascia[i],unit*.18,glow);
      if(close && visible.at(-1).i===i) {
        for(const k of [i,j]) {
          const below=at(directions[k][0]*over,h-.35,directions[k][1]*over);
          stroke(fascia[k],below,frame,line);
          stroke(point(fascia[k],below,.39),point(fascia[k],below,.9),trim,line*2.8);
          if(night)flare(g,below,unit*.15,glow);
        }
      }
    }
    path(g,ridge,dark,trim,line);
    bottom=h+.45;
  }
  const apex=at(0,bottom,0), tip=at(0,bottom+.86,0);
  stroke(apex,tip,accent,line*2);
  const gem=at(0,bottom+.60,0);
  if(gem) {
    flare(g,gem,min(38,unit*(.67+.09*cos(time*1.3))),glow);
    const r=max(2,unit*(active?.235:.17));
    path(g,[[0,-1.6],[1,0],[0,1.6],[-1,0]].map(([x,y])=>({x:gem.x+r*x,y:gem.y+r*y})),
         night?'#fff6bf':accent,night?glow:dark,line);
  }
  return tip;
}

function plaque(g,hit,night,cam,boxes) {
  const {title,glow,ink}=hit.item;
  const {width:w,height:h}=cam;
  const small=w<590 || h<410;
  const height=small?22:26;
  g.font='600 '+(small?11:12)+'px system-ui, sans-serif';
  const width=Math.ceil(g.measureText(title).width+40);
  if(width>w-20 || h<100)return null;
  const tint=night?glow:ink;
  const p=hit.tip;
  const x=min(w-10-width,max(10,p.x-width/2));
  const y=max(small?46:64,p.y-(small?7:12)-height);
  if(y+height>p.y || y+height>h-(small?10:88) ||
     boxes.some(b=>x<b.x+(b.w??b.width)+5 && x+width>b.x-5 && y<b.y+(b.h??b.height)+5 && y+height>b.y-5))return null;
  path(g,[p,{x:x+width/2,y:y+height}],null,tint,.94,false);
  chip(g,x,y,width,height,title,'mark',{strong:true,arrow:true});
  return {x,y,w:width,h:height,width,height,invention:hit.item.id};
}

export function paintLandmarks(g,cam,state,time,hover,network,boxes,clear) {
  if(state.recorded || !state.inventions?.length)return null;
  const {width:w,height:h,project}=cam;
  // The WebGL backdrop and the Canvas fallback share a projection but
  // no depth buffer with the UI. Mask far-side buildings behind the
  // Kernel globe (Ink uses the native kind-25 grid, see ink-gl.mjs).
  const core=network?.center ?? [5,15.37,-31,5.67];
  const middle=project(core);
  const radius=middle && middle.scale*core[3];
  const behind=(x,y)=>middle && hypot(x-middle.x,y-middle.y)<radius;
  const towers=[];
  for(const item of state.inventions) {
    const base=foundation(item,network);
    const {x,y,z,scale}=base;
    const p=project([x,y,z]);
    if(!p || p.depth<2.5*scale)continue;
    const unit=scale*p.scale;
    if(unit<1 || p.x<-unit*3 || p.x>w+unit*3 || p.y<-unit*6 || p.y>h+unit*8)continue;
    const far=middle && p.depth>middle.depth;
    if(far && hypot(p.x-middle.x,p.y-middle.y)+8*unit<radius)continue;
    towers.push({item,base,p,unit,far});
  }
  towers.sort((a,b)=>b.p.depth-a.p.depth);
  const focus=state.inventions.find(v=>v.id===hover) ??
    state.inventions.find(v=>v.id===state.landed) ??
    state.inventions.find(v=>v.district===state.selected) ?? state.inventions[0];
  const night=Boolean(network);
  g.save();g.lineJoin='round';g.lineCap='round';
  for(const tower of towers) {
    if(tower.far) {
      g.save();g.beginPath();g.rect(0,0,w,h);
      g.moveTo(middle.x+radius,middle.y);
      g.arc(middle.x,middle.y,radius,0,tau);
      g.clip('evenodd');
    }
    tower.tip=pavilion(g,cam,tower,night,time,tower.item===focus);
    if(tower.far)g.restore();
  }
  const visible=towers.filter(({tip,far})=>tip && tip.x>10 && tip.x<w-10 && tip.y>0 &&
    tip.y<h && !(far && behind(tip.x,tip.y)));
  const main=visible.find(tower=>tower.item===focus) ??
    visible.find(tower=>tower.item.district===state.selected) ?? visible.at(-1);
  if(main) {
    const tag=plaque(g,main,night,cam,boxes);
    if(tag)boxes.push(tag);
    const {tip,p,unit}=main;
    clear.push({x:min(tip.x,p.x)-1.65*unit,y:min(tip.y,p.y)-unit*.35,
      width:Math.abs(tip.x-p.x)+3.3*unit,height:Math.abs(tip.y-p.y)+unit});
  }
  g.restore();
  towers.reverse();
  return (x,y)=>{
    for(const {p,tip,unit,item,far} of towers) {
      if(!tip || (far && behind(x,y)))continue;
      const dx=tip.x-p.x,dy=tip.y-p.y;
      const t=max(0,min(1,((x-p.x)*dx+(y-p.y)*dy)/max(1,dx*dx+dy*dy)));
      if(hypot(x-p.x-t*dx,y-p.y-t*dy)<=max(12,unit*(1.72-t*.65)))return {invention:item.id};
    }
    return null;
  };
}
