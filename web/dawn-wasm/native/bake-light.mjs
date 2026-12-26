// A native vertex bake of the same directional irradiance volume used by
// spatial/lighting.mjs. Store diffuse response and visibility, retaining
// UVs and normals for material and view-dependent shading on the GPU.
import { gunzipSync } from 'node:zlib';
import { readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { lightSource } from '../site/spatial/light-source.mjs';

const clamp=(v,n=1)=>Math.max(0,Math.min(n,v));
const half=Float32Array.from({length:65536},(_,bits)=>{
  const exp=(bits>>10)&31, frac=bits&1023;
  return (bits<32768?1:-1)*(exp===0?frac*2**-24:exp===31?NaN:(1+frac/1024)*2**(exp-15));
});

export function illumination(name) {
  const meta=lightSource[name],day=name==='ink';
  const raw=gunzipSync(readFileSync(new URL('../site/spatial/'+name+'.light.gz',import.meta.url)),
    {maxOutputLength:meta.bytes});
  if(raw.length!==48*28*56*4*8||createHash('sha256').update(raw).digest('hex')!==meta.sha256)
    throw Error('Unexpected lighting field');
  const field=Float32Array.from({length:raw.length/2},(_,i)=>half[raw.readUInt16LE(2*i)]);
  if(!field.every(Number.isFinite))throw Error('Invalid lighting coefficient');
  const origin=day?[-134,-32,-218]:[-88,-48,-149];
  const span=day?[283,116,327]:[199,109,197];
  const step=[.008,.013,.007];
  const air=day?[.742,.774,.932]:[.088,.144,.317];
  const down=day?[.38,.263,.206]:[.039,.019,.057];
  const sun=day?[.68,.57,-.50]:[-.4,.72,.56];
  const rays=day?[4.07,3.23,2.44]:[.63,.81,1.47];
  const lookup=new Float64Array(16);
  return (position,n,base,emissive)=>{
    const uv=position.map((v,i)=>(v-origin[i])/span[i]+n[i]*step[i]);
    const border=clamp((Math.min(...uv,1-uv[0],1-uv[1],1-uv[2])-.001)/.097);
    const edge=border*border*(3-2*border);
    lookup.fill(0);
    if(edge>0){
      const x=clamp(uv[0]*48-.5,47),y=clamp(uv[1]*28-.5,27),z=clamp(uv[2]*56-.5,55);
      const i=Math.min(Math.floor(x),46),j=Math.min(Math.floor(y),26),k=Math.min(Math.floor(z),54);
      for(let q=0;q<8;q++){
        const w=((q&1)?x-i:1-x+i)*((q&2)?y-j:1-y+j)*((q&4)?z-k:1-z+k)*edge;
        const p=4*(i+(q&1)+48*(j+((q>>1)&1)+28*(k+(q>>2))));
        for(let a=0;a<16;a++)lookup[a]+=w*field[p+(a&3)+(a>>2)*48*28*56*4];
      }
    }
    const sky=.34+.66*clamp(1-edge+lookup[12]);
    const visible=.085+.915*clamp(1-edge+lookup[13]);
    const cosine=Math.max(0,n[0]*sun[0]+n[1]*sun[1]+n[2]*sun[2]);
    return base.map((s,j)=>{
      const a=j*4;
      const reflected=Math.max(0,lookup[a]+lookup[a+1]*n[0]+lookup[a+2]*n[1]+lookup[a+3]*n[2]);
      const diffuse=(down[j]+(air[j]-down[j])*(.5+.5*n[1]))*sky+reflected;
      const illumination=diffuse+visible*rays[j]*cosine/Math.PI;
      const c=s*s*(emissive?.90+.24*illumination:.39+.84*illumination);
      const highlight=Math.max(0,c-.62);
      return Math.sqrt(Math.min(.62,c)+.38*highlight/(highlight+.38));
    });
  };
}
