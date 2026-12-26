import { emitGrid } from '../spatial/ribbons.mjs';
import { verifiedBytes } from '../spatial/data.mjs';
import { loadField } from '../spatial/lighting.mjs';
import { nativeSource } from './ink-source.mjs';
import { districts } from './ink-atlas.mjs';

function demand(ok) {
  if (!ok) throw Error('街の形状データを照合できません。');
}

// Little-endian KGI1 is an offline projection of Geometry and Flight::lens.
// Only data flows into this reader. The renderer never executes supplied code.
export function decodeGeometry(buffer) {
  demand(buffer.byteLength === nativeSource.bytes);
  const view = new DataView(buffer);
  let offset = 0;
  function read32() {
    demand(offset+4 <= buffer.byteLength);
    offset += 4;
    return view.getUint32(offset-4,true);
  }
  function take(Type, count) {
    const size = count*Type.BYTES_PER_ELEMENT;
    demand(offset+size <= buffer.byteLength);
    const data = new Type(buffer,offset,count);
    offset += size;
    return data;
  }
  demand(read32() === 0x3149474b);
  for (const { x,y,z,radius } of districts) {
    const site = take(Float32Array,4);
    demand(site[0]===x && site[1]===y && site[2]===z && Math.abs(site[3]-radius)<.0001);
  }
  function poses() {
    const count = read32();
    demand(count>0 && count<2400);
    return Array.from({ length:count }, () => {
      const p = take(Float32Array,23);
      demand(p.every(Number.isFinite) && p[5]>.4 && p[5]<.8);
      return p;
    });
  }
  const stops = poses(), tour = poses();
  demand(stops.length===districts.length+1 && tour.length>1);
  const folds = take(Float32Array, read32()*5);
  demand(folds.length===120*5 && folds.every(Number.isFinite));
  const grids = take(Uint32Array, read32()*2);
  const surfaces = take(Int16Array, read32()*10);
  const lines = take(Uint8Array, read32()*12);
  const dots = take(Uint8Array, read32()*12);
  const boxes = take(Uint8Array, read32()*20);
  demand(offset===buffer.byteLength && lines.length%24===0 && grids.length>0 && grids.length<=2048);
  const vertexCount = surfaces.length/10;
  let vertices = 0, totalIndices = 0;
  for (let i=0; i<grids.length; i+=2) {
    const rows = grids[i], cols = grids[i+1];
    demand(rows>0 && cols>0 && rows<4096 && cols<128);
    vertices += (rows+1)*(cols+1);
    totalIndices += rows*cols*6;
  }
  demand(vertexCount>0 && vertexCount<=65535 && vertices===vertexCount);
  const indices = new Uint16Array(totalIndices);
  let base=0, k=0;
  for (let i=0; i<grids.length; i+=2) {
    const rows = grids[i], cols = grids[i+1];
    k=emitGrid(indices,k,rows,cols,y=>base+y*(cols+1));
    base += (rows+1)*(cols+1);
  }
  return { stops, tour, folds, grids, surfaces, indices, lines, dots, boxes };
}

export async function meshBytes(name, meta, signal) {
  demand(['ink-native','nexus','corridor'].includes(name));
  return verifiedBytes(new URL('./'+name+'.mesh.gz',import.meta.url),meta,signal);
}

export async function loadGeometry(signal,light=true) {
  const [geometry,field]=await Promise.all([meshBytes('ink-native',nativeSource,signal),
    light?loadField('ink',signal):null]);
  return {...decodeGeometry(geometry),field};
}

// The native camera looks along local −Z. The UI orbits about a target
// instead of the eye, so preserve the eye and field angle when rebasing.
export function viewpoint(pose, district) {
  const [a,b,c,yaw,pitch,half] = pose;
  const d = district ? Math.hypot(district.x-a,district.y-b,district.z-c) : 33;
  return {
    x:a-Math.sin(yaw)*Math.cos(pitch)*d, y:b+Math.sin(pitch)*d,
    z:c-Math.cos(yaw)*Math.cos(pitch)*d, pitch:-pitch, yaw:-yaw, distance:d, half
  };
}

export function sampleTour(samples, seconds) {
  const at = Math.min(samples.length-1,seconds*20), index = Math.floor(at);
  const a = samples[index], b = samples[Math.min(index+1,samples.length-1)];
  return a.map((v,i) => {
    const d = b[i]-v;
    return v + (at-index)*(i===3 ? Math.atan2(Math.sin(d),Math.cos(d)) : d);
  });
}
