// The exported facade is a pair of triangles in world space (Y up).
// Fit a rectangular emitter to its lower left, lower right and upper
// right corners. Read coordinates in the original units (1/128 m).
export const BOX_STRIDE=40;
const SOURCE_STRIDE=24;
function windows({vertices,indices}) {
  const a=new DataView(vertices.buffer,vertices.byteOffset,vertices.byteLength);
  const lights=[];
  for(let i=0;i<indices.length;i+=3) {
    const left=indices[i]*16;
    if(a.getUint8(left+11)!==13)continue;
    const right=indices[i+1]*16,top=indices[i+2]*16;
    if(a.getUint16(left+6,true)!==0||a.getUint16(right+6,true)!==255||
       a.getUint16(top+6,true)!==65535)continue;
    const at=(p,axis)=>a.getInt16(p+axis*2,true);
    const x=at(left,0),y=at(left,1),z=at(left,2);
    const dx=at(right,0)-x,dz=at(right,2)-z;
    const width=Math.hypot(dx,dz),height=at(top,1)-y;
    if(width<1||height<1||at(right,1)!==y||at(top,0)!==at(right,0)||at(top,2)!==at(right,2))continue;
    lights.push({x:x+dx*.5,y:y+height*.5,z:z+dz*.5,
      tx:dx/width,tz:dz/width,w:width*.5,h:height*.5,gain:atColor(a,left)});
  }
  return lights;
}

function atColor(a,p) {
  return Math.round(.2126*a.getUint8(p+8)+.7152*a.getUint8(p+9)+.0722*a.getUint8(p+10));
}

// Associate one nearby, front-facing light with a broad metal face.
// A tall facade should light the eave at its foot, not the next floor.
// Keep this search out of both the render loop and the guest decoder.
function nearest(lights,x,y,z) {
  let source=null,best=(6*128)**2;
  for(const light of lights){
    const dx=light.x-x,dz=light.z-z;
    const depth=dx*light.tz-dz*light.tx,dy=light.y-y;
    if(depth<=0||dy<=0)continue;
    const side=Math.max(0,Math.abs(dx*light.tx+dz*light.tz)-light.w);
    const distance=depth*depth+side*side+dy*dy;
    if(distance<best) {source=light;best=distance;}
  }
  return source;
}

// The exported row of market awnings overlaps: their horizontal faces
// share exactly the same plane. A little extra sheet thickness on one
// side of each joint gives both depth buffers a deterministic front.
// Work in the box's local XZ axes, in units of 1/1024 m.
function fitJoint(data,i,panels) {
  if(data.getInt16(i+16,true)||data.getInt16(i+20,true))return 0;
  const q=data.getInt16(i+18,true),w=data.getInt16(i+22,true);
  const cosine=1-2*(q/32767)**2,sine=2*q*w/32767**2;
  const x=data.getInt16(i,true)*8,z=data.getInt16(i+4,true)*8;
  const top=data.getInt16(i+2,true)*8+data.getUint16(i+8,true);
  const a=data.getUint16(i+6,true),b=data.getUint16(i+10,true);
  const used=new Set();
  for(const p of panels) {
    if(p.top!==top||p.q!==q||p.w!==w)continue;
    const u=(x-p.x)*cosine-(z-p.z)*sine;
    const v=(x-p.x)*sine+(z-p.z)*cosine;
    if(Math.abs(u)<a+p.a&&Math.abs(v)<b+p.b)used.add(p.lift);
  }
  let lift=0;
  while(used.has(lift))lift+=4;
  panels.push({x,z,top,q,w,a,b,lift});
  return lift;
}

// Identical instance layout for the WebGL upload and the KGV packer.
// Zero extents mean no local specular source. The last two signed short4
// attributes are the center and half-width, tangent XZ, half-height and
// luminance. Preserve the original box stream, including rotations.
export function nightBoxes({opaque,boxes}) {
  const lights=windows(opaque),panels=[];
  const data=new DataView(boxes.buffer,boxes.byteOffset,boxes.byteLength);
  const out=new Uint8Array(boxes.byteLength/SOURCE_STRIDE*BOX_STRIDE);
  const v=new DataView(out.buffer);
  for(let i=0,j=0;i<boxes.byteLength;i+=SOURCE_STRIDE,j+=BOX_STRIDE){
    out.set(boxes.subarray(i,i+SOURCE_STRIDE),j);
    if(!lights.length||boxes[i+15]!==0||boxes[i+12]<128||boxes[i+13]<64||
       boxes[i+14]>55||data.getUint16(i+6,true)<128||data.getUint16(i+10,true)<128)continue;
    const p=nearest(lights,data.getInt16(i,true),data.getInt16(i+2,true),data.getInt16(i+4,true));
    if(p) {
      const lift=fitJoint(data,i,panels);
      if(lift)v.setUint16(j+8,Math.min(65535,data.getUint16(i+8,true)+lift),true);
      const values=[p.x,p.y,p.z,p.w,32767*p.tx,32767*p.tz,p.h,p.gain];
      values.forEach((value,k)=>v.setInt16(j+24+2*k,Math.round(value),true));
    }
  }
  return out;
}
