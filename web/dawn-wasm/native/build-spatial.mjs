// node web/dawn-wasm/native/build-spatial.mjs [--check]
// Static KGS1 meshes for Dawn. Both front ends start with the same signed-off
// C++ exports; the guest needs neither a decompressor nor a scene compiler.
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { gunzipSync } from 'node:zlib';
import { districts } from '../site/city/ink-atlas.mjs';
import { decodeGeometry, viewpoint } from '../site/city/ink-mesh.mjs';
import { nativeSource } from '../site/city/ink-source.mjs';
import { nightFlight } from '../site/city/night-lens.mjs';
import { decodeNight } from '../site/city/night-mesh.mjs';
import { nightSource } from '../site/city/night-source.mjs';

const assets = new URL('../../../libraryOS/displayos/assets/spatial/', import.meta.url);
const digest = (data, encoding) => createHash('sha256').update(data).digest(encoding);

export function readSource(name, packed) {
  const ink = name === 'ink';
  const meta = ink ? nativeSource : nightSource[name];
  packed ??= readFileSync(new URL(`../site/city/${ink ? 'ink-native' : name}.mesh.gz`, import.meta.url));
  if (packed.length !== meta.packed || 'sha256-' + digest(packed, 'base64') !== meta.integrity)
    throw Error(`${name}: compressed mesh integrity mismatch`);
  const raw = gunzipSync(packed, { maxOutputLength:meta.bytes });
  if (raw.length !== meta.bytes || (meta.sha256 && digest(raw, 'hex') !== meta.sha256))
    throw Error(`${name}: mesh integrity mismatch`);
  const buffer = raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.length);
  return ink ? decodeGeometry(buffer) : decodeNight(buffer, name);
}

function opening(name, source, network) {
  if (name === 'ink') {
    const pose = source.stops[0];
    const {yaw, pitch, half, distance} = viewpoint(pose, districts[0]);
    return {view:[...pose.slice(0, 3), yaw, pitch, 0, half, distance], sites:districts.map(({x,y,z}) => [x,y,z])};
  }
  const flight = nightFlight(network);
  flight.resize(1920, 1080);
  flight.enter(name);
  const {eye, yaw, pitch, right, up, focal} = flight.project(1920, 1080);
  const sites = [network.center.slice(0, 3), ...network.stations];
  const distance = name === 'corridor' ? 12 : Math.hypot(...eye.map((x, i) => x - sites[0][i]));
  return {view:[...eye, yaw, pitch, Math.atan2(right[1], up[1]), 540 / focal, distance], sites};
}

const bytes = a => Buffer.from(a.buffer, a.byteOffset, a.byteLength);
const point = (a, i, ink) => [a.readInt16LE(i), a.readInt16LE(i+2), a.readInt16LE(i+4) - (ink ? 88*128 : 0)];
const color = (a, i, alpha=255) => [2*a[i], 2*a[i+1], 2*a[i+2], alpha];
const byte = x => Math.min(255, Math.max(0, Math.round(x)));
const same = (a, b) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
const plus = (a, b, k=1) => a.map((x,i) => x + k*b[i]);
const cross = ([x,y,z], [u,v,w]) => [y*w-z*v, z*u-x*w, x*v-y*u];
const length = (a, b) => Math.hypot(a[0]-b[0], a[1]-b[1], a[2]-b[2]);
const inRange = p => p.every(x => x >= -32768 && x <= 32767);

function mesh({view, sites}) {
  const vertices = new Map(), primitives = [];
  function index(p) {
    const key = p.join(',');
    if (!vertices.has(key)) vertices.set(key, {id:vertices.size, p});
    return vertices.get(key).id;
  }
  function emit(a, b, c, kind, width, rgba) {
    // The remote tail of the ink river goes past -256 after undoing its
    // Z bias. Drop whole out-of-range primitives rather than wrapping it.
    if (!inRange(a) || !inRange(b) || !inRange(c)) return;
    if (kind === 1 && same(a,b)) return;
    if (kind === 0 && !cross(plus(b,a,-1), plus(c,a,-1)).some(Boolean)) return;
    primitives.push([index(a), index(b), index(c), kind, byte(width*256), ...rgba.map(byte)]);
  }
  function encode() {
    if (!vertices.size || vertices.size > 60000 || !primitives.length || primitives.length > 22000)
      throw Error(`KGS1 budget exceeded: ${vertices.size} vertices, ${primitives.length} primitives`);
    const out = Buffer.alloc(48 + sites.length*12 + vertices.size*6 + primitives.length*12);
    let i = out.write('KGS1');
    for (const n of [vertices.size, primitives.length, sites.length]) i = out.writeUInt32LE(n, i);
    for (const v of [view, ...sites]) for (const n of v) i = out.writeFloatLE(n, i);
    for (const {p} of vertices.values()) for (const n of p) i = out.writeInt16LE(n, i);
    for (const [a,b,c,...style] of primitives) {
      for (const id of [a,b,c]) i = out.writeUInt16LE(id, i);
      out.set(style, i);
      i += style.length;
    }
    if (i !== out.length) throw Error('KGS1 length mismatch');
    return out;
  }
  const eye = view.slice(0,3).map(n => n*128);
  return {
    encode, get count() {return primitives.length;},
    distance:p => length(p, eye)/128,
    face:(a,b,c,rgba) => emit(a,b,c,0,0,rgba),
    line:(a,b,w,rgba) => emit(a,b,b,1,w,rgba),
    dot:(a,r,rgba) => emit(a,a,a,2,r,rgba)
  };
}

// Retessellate complete rows and columns, sharing the sampled endpoints.
// Globes use the same vertices for the wire grid and the glass.
function grid(out, at, rows, cols, h, w, fill, rim, globe=false) {
  const sample = (y,x) => at(Math.round(y*rows/h), Math.round(x*cols/w));
  for (let y=0; y<h; y++) for (let x=0; x<w; x++) {
    const a=sample(y,x), b=sample(y+1,x), c=sample(y+1,x+1), d=sample(y,x+1);
    if (fill) {
      out.face(a,b,c,fill);
      out.face(a,c,d,fill);
    }
    if (globe) {
      if (x%2 === 1) out.line(a,b,.021,rim);
      if (y%2 === 0) out.line(a,d,.021,rim);
    } else if (rim) {
      if (x === 0 && w > 1) out.line(a,b,.085,rim);
      if (x === w-1) out.line(d,c,.085,rim);
    }
  }
}

function inkSurfaces(out, {grids, surfaces}) {
  const data = bytes(surfaces);
  const gold = [249,187,74,255];
  let base=0;
  for (let i=0; i<grids.length; i+=2) {
    const rows=grids[i], cols=grids[i+1], kind=surfaces[base+3];
    const at = (y,x) => point(data, 2*base + 20*(y*(cols+1)+x), true);
    const draw = (...style) => grid(out, at, rows, cols, ...style);
    const steps = rows === 56 ? 20 : 8;
    switch (kind) {
      case 0: draw(steps,1,[36,25,32,255]); break;
      case 23: draw(Math.ceil(rows/4),2,[33,25,34,255],gold); break;
      case 24: draw(steps,1,[65,37,29,255],gold); break;
      case 25: draw(28,14,[21,77,167,255],[125,222,255,196],true); break;
      case 26: draw(54,2,[197,113,34,255],gold); break;
      case 27: draw(Math.ceil(rows/7),1,null,[240,163,47,167]); break;
      default: throw Error(`Unknown ink surface ${kind}`);
    }
    base += 10*(rows+1)*(cols+1);
  }
}

// Night exports interleave indexed grids and unstructured triangles. Only
// reduce a row after matching every index to the exporter’s two-triangle cell.
function gridRows(indices, offset, stride) {
  if (stride < 2) return 0;
  let rows=0;
  while (offset + 6*(stride-1) <= indices.length) {
    const start = indices[offset];
    for (let x=0; x<stride-1; x++) {
      const a=start+x, b=a+stride, i=offset+x*6;
      if (indices[i]!==a || indices[i+1]!==b || indices[i+2]!==b+1 ||
          indices[i+3]!==a || indices[i+4]!==b+1 || indices[i+5]!==a+1) return rows;
    }
    rows++;
    offset += 6*(stride-1);
    if (indices[offset] !== start+stride) break;
  }
  return rows;
}

// Bake the broad 5-by-2 bars from the paper-wall shader into the near quads.
function paperWall(out, a, b, c, d) {
  if (out.distance(a)>24) return;
  const mix=(p,q,t) => p.map((x,i) => Math.round(x+(q[i]-x)*t));
  const frame=[86,33,15,231];
  for (let j=1; j<5; j++) out.line(mix(a,b,j/5),mix(d,c,j/5),.043,frame);
  out.line(mix(a,d,.5),mix(b,c,.5),.027,frame);
}

function nightSurfaces(out, source, distant=false) {
  const nexus = !!source.network;
  let ring=0;
  for (const {vertices,indices} of [source.opaque, source.glass]) {
    const v = bytes(vertices);
    const position = id => point(v, 16*id);
    for (let i=0; i<indices.length;) {
      const a=indices[i], stride=indices[i+1]-a, kind=v[16*a+11];
      const rows=gridRows(indices, i, stride), cols=stride-1;
      const paint=color(v,16*a+8);
      if (!rows) {
        if (kind === 13) {
          paint[0]*=.85;
          paint[1]*=.77;
          paint[2]*=.71;
        }
        out.face(position(a), position(indices[i+1]), position(indices[i+2]), paint);
        if (kind === 13 && indices[i+1]===a+2 && indices[i+2]===a+3 && indices[i-2]===a+1)
          paperWall(out, position(a),position(a+1),position(a+2),position(a+3));
        i += 3;
        continue;
      }
      i += 6*cols*rows;
      const at = (y,x) => position(a+y*stride+x);
      const draw = (...style) => grid(out, at, rows, cols, ...style);
      if (kind === 20 || (kind === 8 && cols>1)) {
        const detail = distant ? 12 : nexus ? 36 : 20;
        draw(detail,detail/2,[17,120,235,72],[91,227,255,185],true);
      } else if (kind === 5 || kind === 14) {
        const low=at(0,0), high=at(0,cols);
        const center=plus(low,high).map(v => Math.round(v/2));
        if (kind === 14 && out.distance(center) < 9) draw(6,3,[255,207,128,255]);
        else out.dot(center,length(low,high)/256,kind === 14 ? [255,184,91,255] : paint);
      } else if (kind === 11) {
        // Seven concentric slivers per landing become a single lit edge.
        if (ring++%7 === 0) draw(14,1,null,paint);
      } else if (kind === 15) draw(2,3,[52,62,80,255]);
      else if (kind === 0 && cols>1) draw(4,6,paint);
      else {
        if (kind === 8 || kind === 21 || kind === 22) paint[3] = kind === 8 ? 39 : 77;
        const steps = distant ? 6 : nexus ? 26 : 14;
        draw(Math.min(rows,steps),1,paint);
      }
    }
  }
}

// A stable spread within each size/distance band avoids picking only the
// first district in a run of identical lights, beams, or strands.
const spread = i => .6 + (Math.imul(i, 2654435761) >>> 0)/2**32;
const strongest = (items, limit) => items.sort((a,b) => b.score-a.score).slice(0,limit);

function nightBoxes(out, source) {
  const data = bytes(source.boxes);
  const beams=[], leaves=[];
  for (let i=0; i<data.length; i+=24) {
    const center=point(data,i), kind=data[i+15], paint=color(data,i+12);
    const size=[6,8,10].map(j => data.readUInt16LE(i+j)/8); // half extents, in 1/128 units
    const axes=[0,1,2].sort((a,b) => size[b]-size[a]);
    const [long,wide]=axes.map(j => size[j]);
    if (source.network && kind === 0) {
      out.dot(center,long/128,paint);
      continue;
    }
    const score=spread(i)*long*Math.sqrt(wide)/(14+out.distance(center));
    if (kind === 1) paint[3]=145;
    const item={i, center, size, axes, paint, score};
    (kind === 11 ? leaves : beams).push(item);
  }
  const solidCount=source.network ? beams.length : 92;
  const chosen=strongest(beams,solidCount+1360).concat(strongest(leaves,1180));
  for (const [index, {i, center, size, axes, paint}] of chosen.entries()) {
    const [x,y,z,w]=[16,18,20,22].map(j => data.readInt16LE(i+j)/32767);
    const q=[x,y,z];
    function rotate(v) {
      const offset=plus(v,cross(q,plus(cross(q,v),v,w)),2);
      return plus(center,offset).map(Math.round);
    }
    if (data[i+15] === 11) {
      // Three outer tips of the shader's twelve-point leaf, in its own
      // rotated XZ plane. Keeping the lean distinguishes leaves from lights.
      const tip = (x,z) => rotate([x*size[0],.02*size[1],z*size[2]]);
      out.face(tip(1.06,0),tip(-.26,.45),tip(-.26,-.45),paint);
    } else if (index < solidCount) {
      const corners=Array.from({length:8},(_,k) => rotate(size.map((s,j) => k&(1<<j) ? s : -s)));
      for (let j=0; j<3; j++) for (const start of [0,1<<j]) {
        const u=1<<((j+1)%3), v=1<<((j+2)%3);
        const face=paint.map((c,k) => k===3 ? c : c*[.80,1,.67][j]);
        out.face(corners[start],corners[start+u],corners[start+u+v],face);
        out.face(corners[start],corners[start+u+v],corners[start+v],face);
      }
    } else {
      const axis=size.map((s,j) => j === axes[0] ? s : 0);
      out.line(rotate(axis),rotate(axis.map(x => -x)),size[axes[1]]/64,paint);
    }
  }
}

function inkPosts(out, source) {
  const data=bytes(source.boxes), posts=[];
  for (let i=0; i<data.length; i+=20) {
    const p=point(data,i,true), high=Math.round(data.readUInt16LE(i+10)/64);
    const width=data.readUInt16LE(i+8)/4096;
    if (high >= 4 && inRange(p)) posts.push({p,high,width,score:high*spread(i)/(70+out.distance(p))});
  }
  for (const {p,high,width} of strongest(posts,860))
    out.line(plus(p,[0,high,0]),plus(p,[0,-high,0]),width,[33,28,32,255]);
}

function lights(out, source, ink, limit) {
  const data=bytes(source.dots), items=[];
  for (let i=0; i<data.length; i+=12) {
    const p=point(data,i,ink), kind=data[i+11];
    if (!inRange(p)) continue;
    const radius=data.readUInt16LE(i+6)/(ink ? 4096 : 1024);
    const weight=kind === 6 || kind === 14 ? .32 : kind === 0 ? 2 : 1;
    const score=weight*spread(i)*(.04+radius)/(30+out.distance(p));
    items.push({p,radius,score,i});
  }
  for (const {p,radius,i} of strongest(items,limit)) {
    const halo=!ink && !source.network && data[i+11] === 2;
    out.dot(p,halo ? radius*.82 : radius,color(data,i+8,halo ? 74 : 198));
  }
}

// Douglas–Peucker selection keeps the original endpoints, branches and
// sharp corners. Use more tolerance for distant, subpixel bends.
function simplify(path, tolerance) {
  const result=[path[0]];
  function visit(first,last) {
    const a=path[first], b=path[last], delta=plus(b,a,-1);
    let worst=tolerance, split=-1;
    for (let i=first+1; i<last; i++) {
      const d=plus(path[i],a,-1);
      const t=Math.min(1,Math.max(0,dot(d,delta)/(dot(delta,delta)||1)));
      const error=length(d,delta.map(x => x*t));
      if (error>worst) {worst=error; split=i;}
    }
    if (split<0) result.push(b);
    else {visit(first,split); visit(split,last);}
  }
  visit(0,path.length-1);
  return result;
}
const dot = (a,b) => a[0]*b[0]+a[1]*b[1]+a[2]*b[2];

function strands(out, source, ink, budget) {
  const data=bytes(source.lines), paths=[];
  const stride=ink ? 24 : 20, end=ink ? 12 : 6;
  const style=i => ink ? data.readUIntBE(i+6,6) : data.readBigUInt64LE(i+12);
  for (let i=0; i<data.length;) {
    const start=i, key=style(i), rgb=i+(ink ? 8 : 12), kind=data[rgb+3];
    const width=ink ? data.readUInt16LE(i+6)/4096 : data.readUInt16LE(i+16)/2048;
    const path=[point(data,i,ink)];
    // Split at the signed coordinate boundary; do not lose the near end
    // of a long winding thread just because its other end is out of range.
    if (!inRange(path[0])) {i+=stride; continue;}
    do {
      const next=point(data,i+end,ink);
      i += stride;
      if (!inRange(next)) break;
      path.push(next);
    } while (i<data.length && key === style(i) && same(path.at(-1),point(data,i,ink)));
    if (path.length<2) continue;
    const distance=out.distance(path[0]);
    const points=path.length>2 ? simplify(path,2+Math.min(12,distance*.06)) : path;
    let span=0;
    for (let j=1; j<points.length; j++) span+=length(points[j-1],points[j]);
    const priority=ink ? {13:1.6,14:1.4,15:.84,16:1.45,17:50}[kind] : {4:1.7,11:10,12:10}[kind];
    const score=(priority || 1)*spread(start)*(.035+width)*Math.sqrt(span/(3+points.length))/(34+distance);
    const alpha=ink ? (kind===14 ? 54 : 184) : (width ? 169 : 78);
    paths.push({points,score,paint:color(data,rgb,alpha),width});
  }
  const target=out.count+budget;
  for (const {points,paint,width} of strongest(paths,budget)) {
    if (out.count+points.length-1>target) continue;
    for (let j=1; j<points.length; j++) out.line(points[j-1],points[j],width,paint);
    if (out.count===target) break;
  }
}

export function buildSpatial(name, source, nexus) {
  const out=mesh(opening(name,source,nexus.network));
  if (name === 'ink') {
    inkSurfaces(out,source);
    inkPosts(out,source);
    lights(out,source,true,1460);
  } else {
    nightSurfaces(out,source);
    if (name === 'corridor') {
      nightSurfaces(out,nexus,true);
      strands(out,nexus,false,580);
    }
    nightBoxes(out,source);
    lights(out,source,false,name === 'nexus' ? 2600 : 1860);
  }
  strands(out,source,name === 'ink',18800-out.count);
  return out.encode();
}

// The software and indexed renderers sample the same 20 Hz tracks as
// the web flight. The night lenses are evaluated here, once. Ink already
// contains the native film's lens, hinge and model matrix at each key.
export function motionAssets(ink,nexus) {
  const outputs=new Map();
  const save=(name,values)=>{
    if(!values.every(Number.isFinite))throw Error('Nonfinite tour data');
    const data=Buffer.alloc(values.length*4);
    values.forEach((value,i)=>data.writeFloatLE(value,4*i));
    outputs.set(name+'-tour.f32le',data);
  };
  const keys=new Set();
  for(const [scene,seconds] of [['nexus',22],['corridor',9]]) {
    const lens=nightFlight(nexus.network),values=[];
    lens.resize(3840,2160);
    lens.enter(scene);
    lens.tour(false);
    for(let i=0;i<=seconds*20;i++){
      lens.step(.05,keys);
      const {eye,yaw,pitch,right,up,focal}=lens.project(3840,2160);
      const distance=scene==='corridor'?12:Math.hypot(...eye.map((v,j)=>v-nexus.network.center[j]));
      values.push(...eye,yaw,pitch,Math.atan2(right[1],up[1]),1080/focal,distance,lens.bank);
    }
    save(scene,values);
  }
  const values=[];
  for(const pose of ink.tour){
    const {yaw,pitch,half,distance}=viewpoint(pose);
    values.push(...pose.slice(0,3),yaw,pitch,0,half,distance,pose[6],...pose.slice(7,23));
  }
  save('ink',values);
  return outputs;
}

export const GUIDE_POSE_FLOATS=3*16;

// Each paper face has three vertices: XYZ, light, and the wing hinge.
// Capture the original lenses as well as the model; one folded crane is
// shared by all three scenes. Write explicit LE rather than host endianness.
export function guideAssets(ink,nexus) {
  const flight=nightFlight(nexus.network);
  flight.resize(1920,1080);
  flight.enter('nexus');
  // Same order as DisplayOS World. The corridor looks down the bridge,
  // with a different eye and bird orientation from the central sphere.
  const floats=[...flight.pose.slice(7,23)];
  flight.enter('corridor');
  floats.push(...flight.pose.slice(7,23),...ink.stops[0].slice(7,23),...ink.folds);
  if (floats.length!==GUIDE_POSE_FLOATS+600 || !floats.every(Number.isFinite)) throw Error('Invalid crane geometry');
  const crane=Buffer.alloc(floats.length*4);
  floats.forEach((v,i)=>crane.writeFloatLE(v,i*4));
  return new Map([['crane.f32le',crane],['districts.txt',Buffer.from(districts.map(d=>d.name+'\n').join(''))]]);
}

if (process.argv[1] === import.meta.filename) {
  const check=process.argv[2] === '--check';
  if (process.argv.length !== (check ? 3 : 2)) throw Error('Usage: node build-spatial.mjs [--check]');
  const nexus=readSource('nexus');
  const ink=readSource('ink');
  if (!check) mkdirSync(assets,{recursive:true});
  const outputs=new Map([...guideAssets(ink,nexus),...motionAssets(ink,nexus)]);
  for (const [name,source] of Object.entries({nexus,corridor:readSource('corridor'),ink}))
    outputs.set(name+'.kg3',buildSpatial(name,source,nexus));
  for (const [name,data] of outputs) {
    const target=new URL(name,assets);
    if (!existsSync(target) || !data.equals(readFileSync(target))) {
      if (check) throw Error(`${name} is missing or stale`);
      writeFileSync(target,data);
    }
    console.log(name,data.length,'bytes',digest(data,'hex'));
  }
}
