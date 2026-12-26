// Row-major quad grids, shared by the original mesh and the subdivided
// curves used for rendering. Adjacent cells use the same vertex IDs.
export function emitGrid(out,at,rows,cols,rowStart) {
  let left=rowStart(0);
  for(let y=1;y<=rows;y++){
    const right=rowStart(y);
    for(let x=0;x<cols;x++){
      const a=left+x,b=right+x;
      out[at++]=a; out[at++]=b; out[at++]=b+1;
      out[at++]=a; out[at++]=b+1; out[at++]=a+1;
    }
    left=right;
  }
  return at;
}

// Shape-preserving cubic interpolation. Zero the tangent at an extremum
// to avoid overshooting the source coordinate or crossing a fold.
function slope(a,b){
  return a*b>0 ? 2*a*b/(a+b) : 0;
}
function curve(a,b,c,d,t){
  const u=1-t;
  return Math.round(b+(c-b)*t*t*(3-2*t)+t*u*(u*slope(b-a,c-b)-t*slope(c-b,d-c)));
}

const STEPS=6, STRIDE=10, RIBBON=27;

// Evaluate flutter at six intervals per source segment. Merely
// interpolating the displaced screen positions leaves visible corners.
// Preserve the original vertices at the front, so the original scan,
// picking data and verification of the source remain unchanged.
export function refineRibbons({grids,surfaces,indices}) {
  const strips=[];
  let vertex=0, indexCount=0, extra=0, addedIndices=0;
  for(let g=0;g<grids.length;g+=2){
    const rows=grids[g],cols=grids[g+1],width=cols+1;
    if(surfaces[STRIDE*vertex+3]===RIBBON) {
      strips.push({rows,cols,width,vertex,first:indexCount});
      extra+=rows*(STEPS-1)*width;
      addedIndices+=rows*(STEPS-1)*cols*6;
    }
    indexCount+=rows*cols*6;
    vertex+=(rows+1)*width;
  }
  if(STRIDE*vertex!==surfaces.length||indexCount!==indices.length)
    throw Error('Invalid ribbon grid');
  const points=new Int16Array((vertex+extra)*STRIDE);
  points.set(surfaces);
  const faces=new Uint32Array(indexCount+addedIndices);
  let read=0,write=0,base=vertex;
  for(const {rows,cols,width,vertex,first} of strips){
    faces.set(indices.subarray(read,first),write);
    write+=first-read;
    read=first+rows*cols*6;
    const step=width*STRIDE;
    let dst=base*STRIDE;
    for(let y=0;y<rows;y++) {
      const b=(vertex+y*width)*STRIDE,c=b+step;
      const a=y?b-step:b,d=y+1===rows?c:c+step;
      for(let k=1;k<STEPS;k++) {
        const t=k/STEPS;
        for(let x=0;x<step;x+=STRIDE){
          if(points[b+x+3]!==RIBBON||points[c+x+3]!==RIBBON||
            points[b+x+8]!==points[c+x+8]||((points[b+x+9]^points[c+x+9])&7))
            throw Error('Inconsistent ribbon attributes');
          for(let i=x;i<x+9;i++)
            points[dst++]=curve(points[a+i],points[b+i],points[c+i],points[d+i],t);
          // The low bits name the strand and its side. Only lift is continuous.
          const i=x+9;
          const lift=curve(points[a+i]>>3,points[b+i]>>3,points[c+i]>>3,points[d+i]>>3,t);
          points[dst++]=(lift<<3)|(points[b+i]&7);
        }
      }
    }
    write=emitGrid(faces,write,rows*STEPS,cols,y=>{
      const pair=Math.floor(y/STEPS), sub=y%STEPS;
      return sub===0?vertex+pair*width:base+(pair*(STEPS-1)+sub-1)*width;
    });
    base+=rows*(STEPS-1)*width;
  }
  faces.set(indices.subarray(read),write);
  return {surfaces:points,indices:faces};
}
