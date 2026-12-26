// node web/dawn-wasm/native/build-world.mjs [--check]
// Build a read-only, directly uploadable world. The smaller KGS1 projection
// remains the bounded software/audit representation of the same sources.
import { readFileSync, writeFileSync } from 'node:fs';
import { deflateSync, inflateSync } from 'node:zlib';
import { readSource, guideAssets, GUIDE_POSE_FLOATS } from './build-spatial.mjs';
import { BOX_STRIDE, nightBoxes } from '../site/spatial/facade.mjs';
import { refineRibbons } from '../site/spatial/ribbons.mjs';
import { illumination } from './bake-light.mjs';

const out=new URL('../../../libraryOS/displayos/assets/spatial/world.kgv',import.meta.url);
const asBytes=a=>Buffer.from(a.buffer,a.byteOffset,a.byteLength);
const rgb=x=>Math.min(255,Math.max(0,Math.round(x*255)));
const normalize=v=>{const k=Math.hypot(...v);return k>0?v.map(c=>c/k):[0,1,0];};
const pigment=(a,i)=>[a[i],a[i+1],a[i+2]].map(v=>v/127.5);
const words=v=>{const b=Buffer.alloc(v.length*4);v.forEach((x,i)=>b.writeUInt32LE(x,4*i));return b;};

function templates(nexus,ink){
  // Screen quads and the six faces of a cube. The second attribute is
  // the actual twelve-point leaf on the original rotated XZ plane.
  const values=[],quad=[0,1,2,2,1,3];
  for(const v of quad)values.push((v&1)*2-1,(v>>1)*2-1,0,0, 0,0,0,0);
  for(let i=0;i<36;i++){
    const f=Math.floor(i/6),j=f>>1,v=quad[i%6],p=[0,0,0];
    p[j]=(f&1)*2-1;p[(j+1)%3]=(v&1)*2-1;p[(j+2)%3]=(v>>1)*2-1;
    const k=Math.floor(i/3)+i%3,a=2*Math.PI*k/12;
    const radius=k===6?.031:(k%2?.114:.53)*(.66+.34*Math.cos(a));
    const leaf=i%3===2?[0,.32,0]:[Math.cos(a)*radius*2,.04,Math.sin(a)*radius*2];
    // Store a signed face axis (±1, ±2, ±3) and the UV corner. A rotated
    // facade must light its real normal, independent of its template id.
    values.push(...p,p[j]*(j+1),...leaf,v);
  }
  // The first two attributes hold XYZ / reflectance, hinge and the
  // barycentric coordinates of each corner (used to ink the crease).
  const crane=guideAssets(ink,nexus).get('crane.f32le');
  for(let i=0;i<120;i++){
    for(let j=0;j<5;j++)values.push(crane.readFloatLE((GUIDE_POSE_FLOATS+i*5+j)*4));
    for(let j=0;j<3;j++)values.push(Number(i%3===j));
  }
  // Density=1 uses the even routes of the original 512-lane network.
  // Each route stores three XYZ vectors and three timing coefficients.
  const routes=nexus.network.transfers;
  if(routes.length!==512)throw Error('Unexpected transfer map');
  for(let i=0;i<routes.length;i+=2){
    const route=routes[i];
    if(route.length!==12||!route.every(Number.isFinite)||route[10]<=0||route[11]<=0)
      throw Error('Invalid transfer');
    for(let j=0;j<3;j++)values.push(...route.subarray(3*j,3*j+3).map(p=>p*128),route[9+j]);
    values.push(i%5===0?1:0,0,0,0);
  }
  return asBytes(Float32Array.from(values));
}

// All surfaces share xyz/kind i16, uv/axis i16, diffuse RGBA8,
// normal/opacity RGBA8. Ink keeps the exporter's +88 Z bias.
function surface(mesh,ink,bake,glass) {
  const data=asBytes(ink?mesh.surfaces:mesh.vertices);
  const stride=ink?20:16,n=data.length/stride;
  const result=Buffer.alloc(24*n);
  for(let i=0;i<n;i++){
    const o=i*stride,b=i*24;
    const p=[0,2,4].map(j=>data.readInt16LE(o+j)/128);
    const kind=ink?data.readInt16LE(o+6):data[o+11];
    data.copy(result,b,o,o+6);
    result.writeInt16LE(kind,b+6);
    let color,normal,opacity=255;
    if(ink){
      p[2]-=88;
      data.copy(result,b+8,o+8,o+16);
      normal=kind===25?normalize([p[0]-5,p[1]-15.37,p[2]+31]):[0,1,0];
      const base=({23:[.115,.086,.107],24:[.19,.085,.064],25:[.091,.313,.673],
        26:[.61,.33,.065],27:[.125,.082,.102]})[kind]??[.153,.094,.115];
      color=kind===25?base:bake(p,normal,base,false);
    }else{
      for(const j of [0,1])result.writeInt16LE(Math.round(data[o+6+j]*16384/255),b+8+2*j);
      normal=normalize([0,1,2].map(j=>data.readInt8(o+12+j)/127));
      opacity=data[o+15];
      const base=pigment(data,o+8);
      color=glass?base:bake(p,normal,base,[11,13,14].includes(kind));
    }
    result.set([...color.map(rgb),255,...normal.map(v=>rgb(v*.5+.5)),opacity],b+16);
    // The two ink ribbons have no view-dependent normal or opacity.
    // Preserve their exact seed and strand flags in that same attribute.
    if(ink&&(kind===23||kind===27))data.copy(result,b+20,o+16,o+20);
  }
  // Unsigned 32-bit local indices; the GPU uses separate vertex bases.
  if(!mesh.indices.every(v=>v<n)||mesh.indices.length%3)throw Error('Bad surface topology');
  return [result,asBytes(Uint32Array.from(mesh.indices))];
}

function boxes(mesh,ink,bake) {
  const src=asBytes(mesh.boxes),stride=ink?20:24;
  const out=ink?Buffer.alloc(src.length/stride*BOX_STRIDE):asBytes(nightBoxes(mesh));
  for(let o=0,b=0;o<src.length;o+=stride,b+=BOX_STRIDE) {
    if(!ink) {
      const kind=src[o+15],color=pigment(src,o+12);
      if(![11,12,1].includes(kind)){
        const position=[0,2,4].map(j=>src.readInt16LE(o+j)/128);
        out.set(bake(position,[0,1,0],color,false).map(rgb),b+12);
      } else out.set(color.map(rgb),b+12);
      continue;
    }
    src.copy(out,b,o,o+6);
    for(let j=0;j<3;j++)out.writeUInt16LE(Math.max(1,Math.round(src.readUInt16LE(o+8+j*2)/8)),b+6+j*2);
    out.set([...pigment(src,o+16).map(rgb),0],b+12);
    const y=src.readInt16LE(o+6)/4096,x=src.readInt16LE(o+14)/4096;
    const sy=Math.sin(y),cy=Math.cos(y),sx=Math.sin(x),cx=Math.cos(x);
    [cy*sx,sy*cx,-sy*sx,cy*cx].forEach((v,j)=>out.writeInt16LE(Math.round(v*32767),b+16+j*2));
  }
  return out;
}

function strokes(mesh,ink) {
  const src=asBytes(mesh.lines),stride=ink?24:20;
  const out=Buffer.alloc(src.length/stride*20);
  for(let o=0,b=0;o<src.length;o+=stride,b+=20) {
    src.copy(out,b,o,o+6);
    const end=o+(ink?12:6);
    src.copy(out,b+6,end,end+6);
    const hue=o+(ink?8:12),kind=src[hue+3];
    const size=src.readUInt16LE(o+(ink?6:16));
    const alpha=ink?({14:.21,15:.36,0:.55})[kind]??.76:
      (size?.51:.22)*(kind===4?.57:kind===11?1.22:1.);
    out.set([...pigment(src,hue).map(rgb),rgb(alpha)],b+12);
    out.writeUInt16LE(ink?0:size,b+16);
  }
  return out;
}
function points(mesh,ink) {
  const data=Buffer.from(mesh.dots);
  for(let i=0;i<data.length;i+=12) {
    const size=data.readUInt16LE(i+6);
    data.writeUInt16LE(ink?Math.max(1,Math.round(size*.1024)):size,i+6);
    data.set([...pigment(data,i+8).map(rgb),ink?255:166],i+8);
  }
  return data;
}

export function streams(){
  const table=[],vertices=[],indices=[];
  let v=0,e=0;
  function push(data) {const start=v;vertices.push(data);v+=data.length;return start;}
  const sources={nexus:readSource('nexus'),corridor:readSource('corridor'),ink:readSource('ink')};
  push(templates(sources.nexus,sources.ink));
  const night=illumination('night');
  for(const scene of ['nexus','corridor','ink']){
    const ink=scene==='ink',mesh=sources[scene],bake=ink?illumination('ink'):night;
    for(const [source,glass] of [[ink?refineRibbons(mesh):mesh.opaque,false],[mesh.glass,true]]) {
      if(!source){table.push(0,0,0,0);continue;}
      const [data,ids]=surface(source,ink,bake,glass);
      table.push(push(data),data.length/24,e,ids.length/4);
      indices.push(ids);
      e+=ids.length;
    }
    for(const [data,size] of [[boxes(mesh,ink,bake),BOX_STRIDE],[strokes(mesh,ink),20],[points(mesh,ink),12]])
      table.push(push(data),data.length/size);
  }
  return {table:words(table),vertices:Buffer.concat(vertices),indices:Buffer.concat(indices)};
}

// Each DEFLATE stream fits in one staging window. Compressibility is not
// part of the runtime contract, so check the expanded bytes across zlib versions.
export function pack({table,vertices,indices}) {
  const blocks=[];
  for(const stream of [vertices,indices])for(let i=0;i<stream.length;i+=3_200_000) {
    // Reset the index predictor at every independent staging boundary.
    const raw=Buffer.from(stream.subarray(i,i+3_200_000));
    if(stream===indices) for(let j=raw.length-4;j>=4;j-=4)
      raw.writeUInt32LE((raw.readUInt32LE(j)-raw.readUInt32LE(j-4))>>>0,j);
    const z=deflateSync(raw,{level:9});
    blocks.push(words([raw.length,z.length]),z);
  }
  return Buffer.concat([Buffer.from('KGV5'),words([vertices.length,indices.length,blocks.length/2]),table,...blocks]);
}
export function verify(bytes,{table,vertices,indices}){
  if(bytes.toString('ascii',0,4)!=='KGV5'||bytes.readUInt32LE(4)!==vertices.length||
     bytes.readUInt32LE(8)!==indices.length||!bytes.subarray(16,184).equals(table))
    throw Error('Invalid spatial batch manifest');
  let p=184,count=0;
  for(const stream of [vertices,indices])for(let i=0;i<stream.length;){
    const n=bytes.readUInt32LE(p),z=bytes.readUInt32LE(p+4);
    if(!n||n%4||n>3_200_000||n+i>stream.length||z+p+8>bytes.length)throw Error('Invalid spatial upload');
    const raw=inflateSync(bytes.subarray(p+8,p+8+z),{maxOutputLength:n});
    if(stream===indices) for(let j=4;j<n;j+=4)
      raw.writeUInt32LE((raw.readUInt32LE(j)+raw.readUInt32LE(j-4))>>>0,j);
    if(!raw.equals(stream.subarray(i,i+n)))throw Error('Spatial vertex or index stream differs');
    i+=n;p+=8+z;count++;
  }
  if(p!==bytes.length||count!==bytes.readUInt32LE(12))throw Error('Invalid spatial block count');
}
if(process.argv[1]===import.meta.filename){
  const data=streams(),check=process.argv[2]==='--check';
  const file=check?readFileSync(out):pack(data);
  verify(file,data);
  if(!check)writeFileSync(out,file);
  console.log({packed:file.length,vertices:data.vertices.length,indices:data.indices.length,blocks:file.readUInt32LE(12)});
}
