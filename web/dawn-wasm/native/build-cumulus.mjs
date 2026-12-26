// Prepare two exact atlas LODs from the WebGL environment plate.
// node build-cumulus.mjs cumulus.webp [cumulus.kgs]  (omit output for a dry run)
// node build-cumulus.mjs --cpu cumulus.kgs [cumulus.kgc]
// KGS2: magic, two little-endian u32 lengths, then one stream per tier.
// Each tier consists of fixed 32-row RGB blocks, each a u32 byte count
// followed by a zlib stream. Predictor restarts at every scanline.
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {deflateSync, inflateSync} from 'node:zlib';

const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const le = n => {const b = Buffer.alloc(4); b.writeUInt32LE(n); return b};
const cpu = process.argv[2] === '--cpu';
const [file, target, ...extra] = process.argv.slice(cpu ? 3 : 2);
assert(file && !extra.length);
const src = readFileSync(file);
const meta = {source: sha(src), levels: []};
function block(packed,row){
  const {buffer:unpacked,engine}=inflateSync(packed,{maxOutputLength:row*32,info:true});
  assert.equal(engine.bytesWritten,packed.length);
  assert.equal(unpacked.length,row*32);
  for(let y=0; y<unpacked.length; y+=row) {
    let r=0,g=0,b=0;
    for(let i=y; i<y+row; i+=3) {
      const dg=unpacked[i];
      r+=dg+unpacked[i+1]; g+=dg; b+=dg+unpacked[i+2];
      unpacked[i]=r; unpacked[i+1]=g; unpacked[i+2]=b;
    }
  }
  return unpacked;
}
function tier(width, height) {
  const cmd=['-v','error','-nostdin','-threads','1','-filter_threads','1','-i','pipe:0',
    '-frames:v','1','-vf','scale='+width+':'+height+
      ':in_range=tv:out_range=full:in_color_matrix=bt601:flags=lanczos+accurate_rnd+full_chroma_int+bitexact',
    '-pix_fmt','rgb24','-f','rawvideo','pipe:1'];
  const result = spawnSync('ffmpeg',cmd,{input:src,maxBuffer:8*1024*1024});
  assert.equal(result.status,0,result.stderr?.toString() || String(result.error));
  const rgb=result.stdout, row=3*width;
  assert.equal(rgb.length, row*height);
  const chunks=[];
  for(let start=0; start<height; start+=32) {
    const plain=rgb.subarray(start*row,(start+32)*row);
    const delta=Buffer.alloc(plain.length);
    for(let y=0; y<plain.length; y+=row) {
      let g=0,rg=0,bg=0;
      for(let i=y; i<y+row; i+=3) {
        const now=plain[i+1],dr=plain[i]-now,db=plain[i+2]-now;
        delta[i]=now-g; delta[i+1]=dr-rg; delta[i+2]=db-bg;
        g=now; rg=dr; bg=db;
      }
    }
    const packed=deflateSync(delta,{level:9});
    const unpacked=block(packed,row);
    assert.deepEqual(unpacked,plain);
    chunks.push(le(packed.length),packed);
  }
  const packed=Buffer.concat(chunks);
  meta.levels.push({width,height,bytes:packed.length,blocks:chunks.length/2,
    rgb:sha(rgb),ffmpeg:cmd,first:[...rgb.subarray(0,3)],last:[...rgb.subarray(-3)]});
  return packed;
}
// CPU firmware has no zlib dependency. Keep the lower KGS2 tier in its
// original row order, followed by the same eight periodic density/light
// slices as weather.rs. Output is directly addressable and immutable.
function field(){
  const N=112, T=N+1, S=2*T*8;
  const lerp=(x,y,t)=>(x*(256-t)+y*t+128)>>8;
  const smooth=v=>Math.floor(v*v*(3*N-2*v)*256/N**3);
  const hash=(x,z,s)=>{
    let n=(s*65536+z*256+x)>>>0;
    n=Math.imul(n^(n>>>16),0x7feb352d);
    n=Math.imul(n^(n>>>15),0x846ca68b);
    return (n^(n>>>16))>>>24;
  };
  function wave(x,z,n,seed) {
    const X=x*n,Z=z*n;
    const i=Math.floor(X/N)%n,j=Math.floor(Z/N)%n;
    const i1=(i+1)%n,j1=(j+1)%n;
    const t=smooth(X%N),u=smooth(Z%N);
    return lerp(lerp(hash(i,j,seed),hash(i1,j,seed),t),lerp(hash(i,j1,seed),hash(i1,j1,seed),t),u)-128;
  }
  const field=Buffer.alloc(T*S,255);
  const index=(x,z,k,l)=>z*S+(2*k+l)*T+x;
  function trans(x,z,k) {
    const at=index((x+N)%N,(z+N)%N,k,0);
    return ((255-field[at])*field[at+T]+127)/255|0;
  }
  for(let z=0;z<N;z++)for(let x=0;x<N;x++){
    const h=4*wave(x,z,4,1)+2*wave(x,z,8,2)+wave(x,z,16,3)+(wave(x,z,32,4)>>1)+(wave(x,z,64,5)>>2);
    for(let k=0;k<8;k++){
      const edge=(wave(x,z,12,6+k)>>1)+(wave(x,z,26,14+k)>>2)+(wave(x,z,63,22+k)>>2);
      const density=-166+k*66+((h*5)>>3)+edge;
      field[index(x,z,k,0)]=Math.max(0,Math.min(255,density));
    }
  }
  for(let k=1;k<8;k++)for(let z=0;z<N;z++)for(let x=0;x<N;x++){
    const amount=trans(x,z-7,k-1)+trans(x+2,z-7,k-1)+trans(x+1,z-6,k-1)+trans(x+1,z-8,k-1);
    field[index(x,z,k,1)]=Math.min(255,14+((amount*15+32)>>6));
  }
  for(let z=0;z<N;z++)for(let t=0;t<16;t++)field[z*S+t*T+N]=field[z*S+t*T];
  field.copy(field,S*N,0,S);
  assert.equal(sha(field),'49c6ba790cba161a9d2cfb83d815925557f1b32ca2c8d55da493daafa8f3dc77');
  return field;
}
function extract(){
  assert(src.subarray(0,4).equals(Buffer.from('KGS2')));
  const start=12+src.readUInt32LE(4);
  assert.equal(start+src.readUInt32LE(8),src.length);
  const blocks=[];
  let pos=start;
  for(let i=0;i<12;i++){
    const end=pos+4+src.readUInt32LE(pos);
    assert(end<=src.length);
    blocks.push(block(src.subarray(pos+4,end),960*3));
    pos=end;
  }
  assert.equal(pos,src.length);
  const rgb=Buffer.concat(blocks);
  const volume=field();
  meta.levels.push({width:960,height:384,rgb:sha(rgb),volume:sha(volume)});
  return Buffer.concat([rgb,volume]);
}
function pack(){
  const large=tier(1920,768),small=tier(960,384);
  return Buffer.concat([Buffer.from('KGS2'),le(large.length),le(small.length),large,small]);
}
const data=cpu?extract():pack();
if(target)writeFileSync(target,data,{flag:'wx'});
console.log(JSON.stringify({...meta,bytes:data.length,sha256:sha(data)},null,2));
