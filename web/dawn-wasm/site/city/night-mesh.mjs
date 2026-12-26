import { loadField } from '../spatial/lighting.mjs';
import { nightSource } from './night-source.mjs';
import { meshBytes } from './ink-mesh.mjs';

function check(pass) {
  if (!pass) throw Error('電脳中枢のデータが一致しません。');
}

// Native KGN1/KGC1 — surface and box records remain interleaved for
// direct upload. The index buffer stores signed, local deltas.
export function decodeNight(buffer, scene) {
  const hub = scene === 'nexus';
  check((hub || scene === 'corridor') && buffer.byteLength === nightSource[scene].bytes);
  const view = new DataView(buffer);
  let offset = 0;
  function number() {
    check(offset+4 <= buffer.byteLength);
    offset += 4;
    return view.getUint32(offset-4,true);
  }
  function take(Type, count) {
    const size = Type.BYTES_PER_ELEMENT * count;
    check(offset+size <= buffer.byteLength);
    const data = new Type(buffer,offset,count);
    offset += (size+3)&~3;
    return data;
  }
  function floats(count) {
    const a = take(Float32Array,count);
    check(a.every(Number.isFinite));
    return a;
  }
  function section(size, max) {
    const n=number();
    check(n>0 && n<=max);
    return take(Uint8Array,n*size);
  }
  function triangles() {
    const vertices=section(16,400000);
    const count=number();
    check(count>0 && count<=1600000 && count%3===0);
    const deltas=take(Int16Array,count);
    const indices=new Uint32Array(count);
    let index=0;
    for(let i=0;i<count;i++) {
      index+=deltas[i];
      check(index>=0 && index<vertices.length/16);
      indices[i]=index;
    }
    return {vertices,indices};
  }
  check(number()===(hub?0x314e474b:0x3143474b));
  let network;
  if (hub) {
    const center=floats(4);
    const stations=Array.from({length:8},()=>floats(3));
    const transfers=Array.from({length:512},()=>floats(12));
    const lenses=Array.from({length:4},()=>floats(14));
    check(center[3]>0 && transfers.every(a=>a[10]>a[11]&&a[11]>0) && lenses.every(a=>a[6]>.25&&a[6]<1.1));
    network={center,stations,transfers,lenses};
  }
  const opaque=triangles(),glass=triangles();
  const boxes=section(24,80000),lines=section(20,60000),dots=section(12,16000);
  check(offset===buffer.byteLength);
  return {network,opaque,glass,boxes,lines,dots};
}

export async function loadNight(scene, signal, light=true) {
  check(scene==='nexus'||scene==='corridor');
  const [geometry,field]=await Promise.all([meshBytes(scene,nightSource[scene],signal),
    scene==='nexus'&&light?loadField('night',signal):null]);
  return {...decodeNight(geometry,scene),field};
}
