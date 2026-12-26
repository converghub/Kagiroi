// Bake a view of a recorded flight, never a video. The GPU reconstructs the
// sky, each panel, its trajectory and the paper hinges from the guest clock.
// Run from the checkout root. With --write, refresh only this scene's assets.
import assert from "node:assert/strict";
import {readFileSync,writeFileSync} from "node:fs";
import {createHash} from "node:crypto";
import {deflateSync,inflateSync} from "node:zlib";
import {runInNewContext} from "node:vm";
import {foldPaper} from "./fold-paper.mjs";

const root="libraryOS/displayos/assets/spatial/";
const city="web/dawn-wasm/theater/";
const sha=b=>createHash("sha256").update(b).digest("hex");
const source=["cinema","district","flight"].map(name=>readFileSync(city+name+".js","utf8")).join("\n");
const names="cityShapes,cityFrame,cityShot,cityCamera,cityDistrict,cityHorizon,cityTerminal,cityPaper";
const crane=readFileSync(root+"crane.f32le");
// Only checked-in geometry source enters this context. Never load an
// exported timeline or a recorded HTML file as JavaScript.
const {cityShapes,cityFrame,cityShot,cityCamera,cityDistrict,cityHorizon,cityTerminal,cityPaper}=
  runInNewContext("const citySun=[.11797,.17080,-.97822];\n"+
    source.replace("CRANE_DATA",crane.toString("base64"))+"\n;({"+names+"})",{atob});

// The third switch of a private, dual-removal AArch64 diagnostic. Only
// public counts, order and timing are used. No text, addresses or handles.
// Guest receipt cb3120a6676c899eacbfbb060047ee2768996b58a6d89d561bc088603fab011d.
const observation={epoch:3,joined:true,gap_ns:333334416,recovery_ns:337922000,
  members:[{pid:2,pages:12213},{pid:3,pages:724}]};
const projection={kind:"joint",tasks:[],joined:observation.joined,selected:0,
  towers:observation.members.map(({pid,pages},order)=>({
    id:pid,order,kind:pid===2?0:1,ht:1.6+.32*Math.log2(pages+1)
  }))};

// Each 48-byte record is drawn with the resident six-vertex strip template.
// Re-use the A-C diagonal of a real quad, including nonplanar gilded rims.
// A lone triangle has D=C. Never merge across a change of actor or material.
function panels(b,distant=false) {
  const m=b.mesh,out=[];
  function same(a,c,n){
    for(let i=0;i<n;i++)if(m[a+i]!==m[c+i])return false;
    return true;
  }
  for(let i=0;i<m.length;i+=48){
    const quad=i+96<=m.length&&same(i,i+48,3)&&same(i+32,i+64,3)&&
      same(i+6,i+54,3)&&same(i+11,i+59,5)&&same(i+9,i+57,2)&&same(i+41,i+73,2)&&
      m[i+9]===m[i+89]&&m[i+25]===m[i+41]&&m[i+10]===m[i+26]&&m[i+42]===m[i+90];
    const pos=j=>Array.from(m.subarray(j,j+3));
    const p=[pos(i),pos(i+16),pos(i+32),pos(i+(quad?80:32))];
    const center=p[0].map((_,j)=>p.reduce((a,q)=>a+q[j],0)*.25);
    const actor=Math.floor(m[i+15]),rank=m[i+15]-actor;
    assert(actor>=0&&actor<=2&&(!distant||actor===0));
    const tint=pos(i+6),kind=m[i+11];
    assert(Number.isInteger(kind)&&kind>=0&&kind<16);
    const uv=[m[i+9],m[i+10],m[i+41],m[i+42]];
    out.push({p,center,tint,kind,actor,rank,uv,quad,distant});
    if(quad)i+=48;
  }
  assert.equal(out.reduce((s,f)=>s+1+Number(f.quad),0)*48,m.length);
  return out;
}

function layout(){
  const distant=cityShapes(),station=cityShapes(),near=cityShapes();
  cityHorizon(distant);cityTerminal(station);
  cityDistrict(near,cityFrame(projection,1));
  return {faces:[...panels(distant,true),...panels(station),...panels(near)],
    sets:[distant,station,near]};
}

function animation(){
  // A 50 ms spacing matches Dawn's existing tour assets. The last point
  // is the resting pose, outside the 1320 samples of a 60 Hz capture.
  const bytes=Buffer.alloc(441*24*4);
  const view={W:3840,H:2160,height:2160,center:1080};
  for(let i=0;i<=440;i++){
    const time=i/20,shot=cityShot(time),frame=cityFrame(projection,shot.progress);
    const {basis,eye,day,guide:g,lens}=cityCamera(view,frame,{zoom:1,shot},time,[3840,2160]);
    const state=frame.items.map(a=>(a.rise>0?1:-1)*a.intact);
    const values=[...basis,...eye,g.x,g.y,g.depth,g.span,g.yaw,g.roll,g.pitch,lens[0],day,...state,shot.progress];
    assert.equal(values.length,24);
    assert(values.every(v=>Number.isFinite(Math.fround(v))));
    values.forEach((v,j)=>bytes.writeFloatLE(v,(i*24+j)*4));
  }
  return bytes;
}

// One depth map per direction, never a baked view of the city. Keep direct
// visibility and the two hemispheres separate for the double-sided sheets.
// The shader fades this contact shadow out as tiles leave their neighbours.
function sunlight(faces){
  const close=faces.filter(f=>!f.distant);
  const dot=(p,q)=>p[0]*q[0]+p[1]*q[1]+p[2]*q[2];
  const cross=([x,y,z],[a,b,c])=>[y*c-z*b,z*a-x*c,x*b-y*a];
  const unit=p=>{const s=1/(Math.sqrt(dot(p,p))||1);return p.map(x=>x*s)};
  for(const f of close){
    const [a,b,c]=f.p;
    f.normal=unit(cross(b.map((x,i)=>x-a[i]),c.map((x,i)=>x-a[i])));
    f.light=[0,0,0,0,0];
  }
  const center=[-1,1.25,3.2];
  function cast(dir,key){
    const size=key?1536:768,k=size/31;
    const r=unit(cross(dir,[0,1,0])),u=cross(dir,r);
    const flat=p=>[size/2+k*dot(r,p),size/2+k*dot(u,p),k*dot(dir,p)];
    const off=flat(center);
    const project=p=>[size/2-off[0]+k*dot(r,p)+size/2,size/2-off[1]+k*dot(u,p)+size/2,k*dot(dir,p)];
    const depth=new Float32Array(size*size).fill(-1e6);
    function paint(a,b,c){
      const dx=b[0]-a[0],dy=b[1]-a[1],ex=c[0]-a[0],ey=c[1]-a[1];
      const area=dx*ey-dy*ex;
      if(Math.abs(area)<.00001)return;
      const x0=Math.max(0,Math.ceil(Math.min(a[0],b[0],c[0])));
      const x1=Math.min(size-1,Math.floor(Math.max(a[0],b[0],c[0])));
      const y0=Math.max(0,Math.ceil(Math.min(a[1],b[1],c[1])));
      const y1=Math.min(size-1,Math.floor(Math.max(a[1],b[1],c[1])));
      for(let y=y0;y<=y1;y++)for(let x=x0;x<=x1;x++){
        const p=((x-a[0])*ey-(y-a[1])*ex)/area,q=((y-a[1])*dx-(x-a[0])*dy)/area;
        if(p<0||q<0||p+q>1)continue;
        const i=y*size+x;
        depth[i]=Math.max(depth[i],a[2]+p*(b[2]-a[2])+q*(c[2]-a[2]));
      }
    }
    for(const f of close){
      const [a,b,c,d]=f.p.map(project);
      paint(a,b,c);
      if(f.quad)paint(a,c,d);
    }
    for(const f of close){
      const [x,y,z]=project(f.center),a=Math.round(x),b=Math.round(y);
      const cos=dot(dir,f.normal),w=Math.abs(cos);
      const delta=a<0||b<0||a>=size||b>=size?-1e6:depth[b*size+a]-z;
      const visible=delta*w<.92;
      if(key)f.light[4]+=Number(visible);
      else{
        const j=cos>0?0:1;
        f.light[j]+=w*(visible?1:Math.min(1,Math.max(0,delta/(k*7.6))));
        f.light[j+2]+=w;
      }
    }
  }
  for(let j=0;j<24;j++){
    const y=(j+.5)/12-1,r=Math.sqrt(1-y*y),a=j*2.39996323;
    cast([r*Math.cos(a),y,r*Math.sin(a)],false);
  }
  for(const [x,y] of [[0,0],[-1,.5],[1,-.5],[-.5,-1],[.5,1]])
    cast(unit([.11797+x*.017,.1708+y*.017,-.97822]),true);
  for(const f of close){
    const [a,b,c,d,sun]=f.light;
    f.ao=[a/(c||1),b/(d||1),sun/5,1];
    delete f.light;delete f.normal;
  }
}

// Four signed 16-bit corners with a per-record scale, UV rectangle,
// albedo and directional visibility; built-in device formats only.
function packStones(faces){
  const out=Buffer.alloc(faces.length*48);
  let offset=0;
  function short(x){
    assert(Number.isFinite(x));out.writeInt16LE(Math.round(x),offset);offset+=2;
  }
  function byte(x){
    assert(Number.isFinite(x));
    out.writeUInt8(Math.max(0,Math.min(255,Math.round(255*x))),offset++);
  }
  const hash=x=>{const t=Math.sin(x)*12365.721;return t-Math.floor(t)};
  for(const f of faces){
    const {actor,rank,distant,p,center,uv,tint,kind}=f;
    const scale=distant?128:actor?2048:1024;
    const noise=hash(23.71*center[0]+53.47*center[1]-15.12*center[2]);
    const meta=[kind,scale,(actor===1?1:actor===2?-1:0)*rank*32767,noise*32767];
    for(let j=0;j<4;j++){for(const x of p[j])short(x*scale);short(meta[j])}
    // The perforated tiles repeat. Subtract a whole pattern period, not
    // the nearby vertex's fractional phase, to preserve the derivative.
    const base=uv[0]>16?Math.floor(uv[0]/8)*8:0;
    for(const [j,x] of uv.entries())short((x-(j%2?0:base))*1024);
    for(const x of tint)byte(x/1.32);
    byte(hash(38.31*noise+center[0]));
    for(const x of f.ao||[.92,.92,1.,1.])byte(x);
  }
  assert.equal(offset,out.length);
  return out;
}

// IN[1] contains the family, a signed side and two independent phases.
// IN[2] is model-specific. Each six-vertex billboard is positioned on
// the GPU. No CPU particle updates or screen-sized textures per frame.
function packLights(){
  const a=[],tau=Math.PI*2;
  let x=93142635;
  const rand=()=>{x^=x<<13;x^=x>>>17;x^=x<<5;return (x>>>0)/4294967296};
  function add(...args){assert.equal(args.length,8);a.push(...args)}
  for(let j=0;j<684;j++)add(0,0,rand(),rand(),3+rand()*15,rand(),rand(),rand());
  for(const side of [-1,1]){
    const h=projection.towers[side<0?0:1].ht;
    for(let j=0;j<692;j++)add(1,side,rand(),rand(),h,rand(),rand(),rand());
    // During the hush use two continuous filaments and sparse moving
    // sparks. Both close at integer turns. Reuse twelve of eighteen
    // climbing runs so the allocation and instance budget stay fixed.
    const start=a.length;
    for(const [n,s] of [[640,1],[600,-1]])
      for(let j=0;j<n;j++)add(2,side,j/n,s,h,0,s<0?.8:.32,0);
    for(let j=0;j<144;j++)add(2,side,rand(),j%2?1:-1,h,rand(),rand(),1);
    assert.equal(a.length-start,8*(76+12*109));
    for(let j=0;j<6;j++){
      const lift=.46+rand(),speed=rand();
      for(let i=0;i<=108;i++)add(3,side,i/108,j*3.05,h,lift,speed,j%4);
    }
  }
  for(let j=-11;j<=11;j++){
    const y=.728+.041*j,z=1.449+.056*j;
    for(let i=0;i<132;i++)add(4,j,i/131,j%3===0?1:0,y,z,j%2?.24:-.327,j%2);
    for(let i=0;i<6;i++)add(5,j,rand(),rand(),y,z,j%2?.24:-.327,j%2);
  }
  // Spun silk from the real wing vertices, plus two unhinged rear folds.
  for(const index of [...cityPaper.tips,cityPaper.tail,cityPaper.vane]){
    const [a,b,c,wing]=cityPaper.points[index];
    for(let i=0;i<360;i++)add(6,wing,i/359,0,a,b,c,tau*i/360);
    for(let j=0;j<73;j++)add(7,wing,rand(),rand(),a,b,c,rand()*tau);
  }
  const b=Buffer.alloc(a.length*4);
  a.forEach((f,i)=>{assert(Number.isFinite(f));b.writeFloatLE(f,i*4)});
  return b;
}

// Native CPU fallback for guests without a resident GPU. The reserved
// face byte carries an actor and a threshold. Far terrain and high-frequency
// trim are omitted before quantization. The flight and the paper remain 3D.
function software(faces){
  const coords=[],primitives=[],index=new Map();
  function vertex(p){
    const q=p.map(x=>Math.round(128*x));
    const key=q.join(",");
    if(!index.has(key)){index.set(key,index.size);coords.push(...q)}
    return index.get(key);
  }
  for(const {p,tint,kind,actor,rank,quad} of faces){
    if(!actor||kind===8)continue;
    const [a,b,c,d]=p.map(vertex);
    const tag=(actor-1)*128+Math.max(1,Math.round(rank*127));
    const pixels=kind===1?[255,187,97]:tint.map(x=>Math.min(255,Math.round(x*230)));
    for(const [x,y,z] of quad?[[a,b,c],[a,c,d]]:[[a,b,c]]){
      if(x===y||y===z||x===z)continue;
      const row=Buffer.alloc(12);
      row.writeUInt16LE(x);row.writeUInt16LE(y,2);row.writeUInt16LE(z,4);
      row.set([0,tag,...pixels,255],6);primitives.push(row);
    }
  }
  assert(index.size<=60000&&primitives.length<=22000);
  const head=Buffer.alloc(72+coords.length*2);
  head.write("KGS1");
  [index.size,primitives.length,2].forEach((x,i)=>head.writeUInt32LE(x,4+i*4));
  [0,0,0,0,0,0,.5,14,-3.35,0,0,3.35,0,0].forEach((x,i)=>head.writeFloatLE(x,16+i*4));
  coords.forEach((x,i)=>head.writeInt16LE(x,72+2*i));
  return Buffer.concat([head,...primitives]);
}

function archive(){
  const {faces}=layout();
  sunlight(faces);
  const stones=packStones(faces),paper=foldPaper(cityPaper),lights=packLights();
  const body=Buffer.concat([stones,paper,lights]);
  // Leave headroom for the existing 29,190,996 bytes at 3840×2160.
  assert(body.length<=3200000&&body.length%16===0);
  const packed=deflateSync(body,{level:9});
  assert(inflateSync(packed,{maxOutputLength:body.length}).equals(body));
  const header=Buffer.alloc(28);
  header.write("KGA1");
  [1,faces.length,paper.length/32,lights.length/32,body.length,packed.length]
    .forEach((n,i)=>header.writeUInt32LE(n,4+4*i));
  console.log("stone panels",faces.length,"paper vertices",paper.length/32,
    "light samples",lights.length/32,"VBO bytes",body.length);
  return Buffer.concat([header,packed]);
}

assert.deepEqual(process.argv.slice(2).filter(x=>x!=="--write"),[]);
for(const [file,bytes] of [["dawn.kga",archive()],["dawn-tour.f32le",animation()],
  ["dawn.kg3",software(layout().faces)],["paper-dawn.f32le",foldPaper(cityPaper)]]){
  if(process.argv.includes("--write"))writeFileSync(root+file,bytes);
  assert(readFileSync(root+file).equals(bytes),file+" is stale");
  console.log(file,bytes.length,sha(bytes));
}
