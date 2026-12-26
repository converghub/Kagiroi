// Leave out what the frame can't show. Static geometry is cut into runs of
// consecutive records, each with a bounding sphere; a run out of view costs
// one test here instead of thousands of vertices on the GPU.
const {hypot,min,max,ceil,floor,sqrt}=Math;

// The four sides and the eye plane of a camera's clip matrix.
export function frustum({screen:m}) {
  const planes=[[m[3],m[7],m[11],m[15]]];
  for(const i of [0,1]) for(const s of [1,-1])
    planes.push([0,4,8,12].map(k=>m[k+3]+s*m[k+i]));
  for(const p of planes) {
    const n=hypot(p[0],p[1],p[2]);
    for(let i=0;i<4;i++) p[i]/=n;
  }
  return (x,y,z,r)=>{
    for(const p of planes) if(p[0]*x+p[1]*y+p[2]*z+p[3]<-r) return false;
    return true;
  };
}

// Both exports keep positions as three shorts, 128 to the unit. `corners`
// are the byte offsets of those in a record of `stride` bytes; `ids` picks
// records by index. The fourth value of a sphere is its radius, with
// `margin` for whatever a shader moves later. `sizes` adds the largest
// half diagonal of the boxes in the run: [byte offset, units per step].
export function clusters(total,per,{bytes,stride,corners=[0],ids=null,shift=0,sizes=null},margin=0) {
  const data=new Int16Array(bytes.buffer,bytes.byteOffset,bytes.byteLength>>1);
  const step=stride/2, spheres=new Float32Array(4*ceil(total/per));
  for(let n=0;n*per<total;n++) {
    let ax=32767,ay=32767,az=32767,bx=-32768,by=-32768,bz=-32768;
    for(const corner of corners) {
      const at=corner/2;
      for(let i=n*per,end=min(total,i+per);i<end;i++) {
        const o=(ids?ids[i]:i)*step+at, x=data[o], y=data[o+1], z=data[o+2];
        if(x<ax)ax=x;
        if(x>bx)bx=x;
        if(y<ay)ay=y;
        if(y>by)by=y;
        if(z<az)az=z;
        if(z>bz)bz=z;
      }
    }
    let reach=0;
    if(sizes) for(let i=n*per,end=min(total,i+per);i<end;i++) {
      const o=i*step+sizes[0]/2, x=data[o]&65535, y=data[o+1]&65535, z=data[o+2]&65535;
      reach=max(reach,x*x+y*y+z*z);
    }
    spheres.set([(ax+bx)/256,(ay+by)/256,(az+bz)/256+shift,hypot(bx-ax,by-ay,bz-az)/256+margin+(sizes?sqrt(reach)*sizes[1]:0)],4*n);
  }
  return {spheres,per,total};
}
// The summed length of the lines in each run: how much ink it holds.
export function lengths(total,per,{bytes,stride,corners:[from,to]}) {
  const data=new Int16Array(bytes.buffer,bytes.byteOffset,bytes.byteLength>>1), sums=new Float32Array(ceil(total/per));
  for(let i=0;i<total;i++) {
    const a=(i*stride+from)/2, b=(i*stride+to)/2;
    const x=data[a]-data[b], y=data[a+1]-data[b+1], z=data[a+2]-data[b+2];
    sums[floor(i/per)]+=sqrt(x*x+y*y+z*z)/128;
  }
  return sums;
}

// Bring records that stand near each other together, along a curve through
// cells of `size` units. Inside a cell they keep the order they came in, and
// with it which stroke lies over which.
export function gather(bytes,stride,size=16) {
  const data=new Int16Array(bytes.buffer,bytes.byteOffset,bytes.byteLength>>1), total=bytes.byteLength/stride;
  const spread=v=>{v=(v|v<<16)&0x30000ff;v=(v|v<<8)&0x300f00f;v=(v|v<<4)&0x30c30c3;return (v|v<<2)&0x9249249;};
  const keys=new Float64Array(total), cell=v=>floor((v/128+256)/size)&63;
  for(let i=0;i<total;i++) {
    const o=i*stride/2;
    keys[i]=(spread(cell(data[o]))+2*spread(cell(data[o+1]))+4*spread(cell(data[o+2])))*2**24+i;
  }
  keys.sort();
  const out=new Uint8Array(bytes.byteLength), from=new Uint32Array(1);
  for(let i=0;i<total;i++) {
    from[0]=keys[i]%2**24;
    const at=from[0]*stride;
    for(let k=0,to=i*stride;k<stride;k++) out[to+k]=bytes[at+k];
  }
  return out;
}

// Neighboring visible runs are joined, in their original order. `step`
// may thin a run; runs of a different step are not joined.
export function visible({spheres,per,total},seen,paint,step=null) {
  let from=-1,kind=1;
  const flush=to=>{
    if(from>=0) paint(from*per,min(total,to*per)-from*per,kind);
    from=-1;
  };
  const n=spheres.length/4;
  for(let i=0;i<n;i++) {
    const x=spheres[4*i],y=spheres[4*i+1],z=spheres[4*i+2],r=spheres[4*i+3];
    if(!seen(x,y,z,r)) {flush(i);continue;}
    const k=step?step(x,y,z,r,i):1;
    if(from>=0 && k!==kind) flush(i);
    if(from<0) {from=i;kind=k;}
  }
  flush(n);
}
