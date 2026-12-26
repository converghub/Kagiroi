import { camera } from '../spatial/camera.mjs';
export { camera };
import { districts } from './ink-atlas.mjs';
import { chip } from './plates.mjs';

const { cos, sin, max, min, PI, hypot } = Math;
const tau = PI * 2;
const countFormat = new Intl.NumberFormat('ja-JP');
export const clamp = (n, lo, hi) => max(lo, min(hi, n));
const mix = (a, b, t) => a + (b - a) * t;
const point = ({ x, y, z }) => [x, y, z];

function path(g, points, color, width = 0) {
  if (points.some(p => !p)) return;
  g.beginPath();
  g.moveTo(points[0].x, points[0].y);
  for (let j = 1; j < points.length; j++) g.lineTo(points[j].x, points[j].y);
  if (width) {
    g.strokeStyle = color;
    g.lineWidth = width;
    g.stroke();
  } else {
    g.fillStyle = color;
    g.fill();
  }
}

function ellipse(g, x, y, w, h, color, line = 0, rotation = 0) {
  g.beginPath();
  g.ellipse(x, y, w, h, rotation, 0, tau);
  if (line) {
    g.lineWidth = line;
    g.strokeStyle = color;
    g.stroke();
  } else {
    g.fillStyle = color;
    g.fill();
  }
}

function glow(g, x, y, r, color) {
  const fog = g.createRadialGradient(x, y, 0, x, y, r);
  fog.addColorStop(0, color + 'df');
  fog.addColorStop(.24, color + '59');
  fog.addColorStop(1, color + '00');
  g.fillStyle = fog;
  g.fillRect(x-r, y-r, r*2, r*2);
}

function sample(steps, at) {
  return Array.from({ length: steps + 1 }, (_, j) => at(j / steps));
}

function signal(g, route, phase, color, size) {
  const at = phase*(route.length-1), i = Math.floor(at);
  const p = route[i], q = route[i+1];
  if (!(p && q)) return;
  const x = mix(p.x,q.x,at-i), y = mix(p.y,q.y,at-i);
  const tail = route[max(0,i-1)];
  if (tail && hypot(x-tail.x,y-tail.y) < 120) path(g,[tail,{x,y}],color+'8f',size*.6);
  glow(g,x,y,size*4,color);
  ellipse(g,x,y,size*.63,size*.63,'#ffefc8');
}

export function road(g, from, to, time) {
  // Only the caller's independently reproduced peers can send a road here.
  const route = sample(60, t => ({
    x: mix(from.x,to.x,t), y: mix(from.y,to.y,t)-sin(PI*t)*min(88,hypot(from.x-to.x,from.y-to.y)*.21)
  }));
  path(g,route,'#096559bb',6);
  path(g,route,'#99ffe5',1.8);
  for (let i=0; i<4; i++) signal(g,route,(time*.18+.25*i)%1,'#66ffe1',2.2);
  glow(g,to.x,to.y,21,'#39ffc4');
  for (const r of [6,9,13]) ellipse(g,to.x,to.y,r,r,'#b6ffea',1.1);
  return route;
}

export function follows(route, x, y) {
  for (let i = 1; i < route.length; i++) {
    const a = route[i-1], b = route[i];
    const dx = b.x-a.x, dy = b.y-a.y;
    const t = clamp(((x-a.x)*dx+(y-a.y)*dy)/(dx*dx+dy*dy || 1), 0, 1);
    if (hypot(x-a.x-t*dx,y-a.y-t*dy)<8) return true;
  }
  return false;
}

export function shortName(name) {
  return Array.from(String(name)).slice(0,11).join('').replace(/[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/g,'');
}

// Only this city's signed comparisons belong on its DisplayOS district.
// The atlas already checked the signature, issuer, measurements and order.
// Do not give the painter the identity, journal, token or permission to edit.
export function displayChanges(atlas) {
  if (!atlas?.signed) return [];
  const rows=atlas.active?.id===atlas.id?[atlas.active]:[];
  for (const event of atlas.history) {
    if (rows.length>=4) break;
    if (event.id===atlas.id) rows.push(event);
  }
  return rows.map(({trial,reason})=>({
    before:trial.before,after:trial.after,
    saved:trial.faster===false?0:1-trial.after/trial.before,
    status:reason==='withdrawn'?'撤回':reason==='superseded'?'旧版':'採用'
  }));
}

// The arc shows the fraction of measured time saved, if that was confirmed. The newest one
// sits closest to the district. Faded tracks are previous decisions.
export function drawChanges(g,state,p,radius) {
  if (state.recorded || !state.changes?.length || radius<3) return;
  g.save();
  g.lineCap='round';
  const base=clamp(radius*1.22,14,110);
  const start=-PI/2;
  for (const [i,event] of state.changes.entries()) {
    const radius=base+i*5;
    const end=start+tau*event.saved;
    const tint=event.status==='採用'?'#6affa8':event.status==='撤回'?'#ffba60':'#aec9ff';
    g.globalAlpha=i===0?1:.58;
    g.lineWidth=3.5;
    g.strokeStyle='#05152caa';
    g.beginPath();
    g.arc(p.x,p.y,radius,start,start+tau);
    g.stroke();
    g.lineWidth=2;
    g.strokeStyle=tint;
    g.beginPath();
    g.arc(p.x,p.y,radius,start,end);
    g.stroke();
    const x=p.x+radius*cos(end), y=p.y+radius*sin(end);
    g.fillStyle=tint;
    if (event.status==='撤回') g.fillRect(x-2.25,y-2.25,4.5,4.5);
    else {
      g.beginPath();
      g.arc(x,y,2.3,0,tau);
      g.fill();
    }
  }
  g.restore();
}

export function markers(g, cam, state, time, hover, flashes) {
  const { width:w, height:h, project } = cam;
  const compact = w < 590 || h < 410;
  const hits = [], labels = [], roads = [];
  const inkGold = state.recorded ? '#8e8075' : '#c67417';
  for (const site of districts) {
    const { id, name, radius } = site;
    const p = project(point(site));
    if (!p) continue;
    const r = radius*p.scale;
    if (r > min(w,h)*1.16 || p.x+r < 0 || p.y+r < 0 || p.x-r > w || p.y-r > h) continue;
    const selected = id === state.selected, count = state.counts[id] ?? 0;
    const tint = selected ? '#df5920' : inkGold;
    // A count change triggers one glint. Its animation is not a timestamp,
    // a claim of kernel traffic, or a measure of how busy the district is.
    const age = time-flashes[id];
    if (count > 0 && age < .73 && !state.recorded) {
      const light=1-age/.73;
      glow(g,p.x,p.y,r*light*.68,'#ffc453');
    }
    if (selected || hover === id || count > 0) {
      const breath = state.recorded ? 0 : .5 + .5 * cos(2.19*time + id);
      const length = r * ((selected || hover === id ? 1.46 : 1.21) + breath * .065);
      const ring = sample(48,u=>project([site.x+radius*cos(u*tau)*length/r,site.y+.16,site.z+radius*sin(u*tau)*length/r]));
      path(g,ring,tint, selected ? 1.85 : .93);
    }
    if (id===2 && state.adopted && !state.recorded) {
      for (const k of [1.18,1.31,1.49]) {
        const ring = sample(60,u=>project([site.x+radius*cos(u*tau)*k,site.y+k*1.4,site.z+radius*sin(u*tau)*k]));
        path(g,ring,'#028e85',1.5);
      }
    }
    if (id===2) drawChanges(g,state,p,r);
    const lift = id===0 ? .58 : .08;
    hits.push({ id, x:p.x, y:p.y-lift*r, rx:max(14,1.18*r), ry:max(14,(lift+.74)*r), depth:p.depth });
    const who = state.recorded ? [] : state.residents.filter(a => a.district === id);
    const title = compact ? name : [name, count > 0 ? countFormat.format(count) : '',
      who.length ? shortName(who[0].name)+(who.length>1 ? '+'+(who.length-1) : '') : ''].filter(Boolean).join('  ·  ');
    const score = (selected?1000:0)+(hover===id?900:0)+(who.length?120:0)+(count?60:0)+(id<6?50:0)+(id===0?25:0)+min(25,r);
    labels.push({id,title,tint,score,selected,p,r});
  }
  const boxes = [];
  const keepClear = labels.filter(l => l.id<6 || l.selected || l.r>42)
    .map(({p,r}) => ({x:p.x-r*.61,y:p.y-r*.65,width:r*1.22,height:r*1.01}));
  g.font = '600 ' + (compact ? 11 : 12) + 'px system-ui, sans-serif';
  if (!state.recorded && state.adopted) {
    const display = project(point(districts[2]));
    const origin = display && display.x > 0 && display.x < w && display.y > 0 && display.y < h
      ? display : { x:w/2, y:h };
    let y = h * .13;
    for (const peer of state.peers.slice(0, compact ? 2 : 4)) {
      const title = shortName(peer.name);
      const width = min(w*.43, g.measureText(title).width + 31);
      const box = { x:w-width-14, y, width, height:25 };
      const route = road(g,origin,{ x:box.x-20, y:y+12.5 },time);
      chip(g,box.x,box.y,box.width,box.height,title,'ok');
      boxes.push(box);
      roads.push({ ...box, x:box.x-36, width:width+36, road:peer.id, route });
      y += 34;
    }
  }
  const clear=[];
  const pick=state.paintLandmarks?.(g,cam,state,time,hover,null,boxes,clear);
  const limit = (compact ? 3 : w<820 ? 5 : 7) + boxes.length;
  for (const {id,title,score,p,selected,r,tint} of labels.sort((a,b) => b.score-a.score)) {
    if (boxes.length >= limit || (score<45 && boxes.length>=2)) break;
    const width = min(w-16,g.measureText(title).width+31);
    const height = compact ? 22 : 25;
    const up = p.y - r * (id === 0 ? 1.66 : .75);
    const down = p.y + .85*r;
    const lower = p.y > .66*h && down+height+16 < h - 20;
    const placements = lower ? [[down,1],[up,-1]] : [[up,-1],[down,1]];
    for (const [near,sign] of placements) {
      const x = clamp(p.x-width/2, 7, w-width-7);
      const y = sign < 0 ? near-height-10 : near+9;
      if (y < 9 || y+height > h-12 || p.x < 0 || p.x > w || p.y < 0 || p.y > h ||
        (selected ? [...boxes,...clear] : [...boxes,...keepClear,...clear]).some(b => x < b.x+b.width+6 && b.x < x+width+6 && y < b.y+b.height+5 && b.y < y+height+5)) continue;
      if (y+height>h*.65 && y<h*.86 && x+width > w*.53 && x<w*.79) continue;
      const box = { x,y,width,height,id };
      boxes.push(box);
      const root = { x:p.x,y:near };
      path(g,[root,{x:x+width/2,y:sign<0?y+height:y}],tint,.8);
      ellipse(g,root.x,root.y,1.6,1.6,tint);
      chip(g,x,y,width,height,title,selected?'mark':'live',{strong:selected});
      break;
    }
  }
  hits.sort((a,b)=>a.depth-b.depth);
  return (x,y) => {
    const inside = b => x>=b.x && x<=b.x+b.width && y>=b.y-3 && y<=b.y+b.height+3;
    return roads.find(inside) ?? boxes.find(inside) ?? pick?.(x,y) ??
      hits.find(v => hypot((v.x-x)/v.rx,(v.y-y)/v.ry) < 1) ??
      roads.find(v => follows(v.route,x,y));
  };
}
