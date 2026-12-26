import { activateCad, shapes, colours } from './cad-program.mjs';
import { readDrawing, compareDrawings } from './cad-dxf.mjs';

// A small flange drawing. All four kinds have context and a real edit.
// Reversed segments and changed handles deliberately exercise matching.
export function trialDrawing(next) {
  const rows=[0,'SECTION',2,'HEADER',9,'$INSUNITS',70,4,0,'ENDSEC',0,'SECTION',2,'ENTITIES'];
  function circle(id,x,y,r) {rows.push(0,'CIRCLE',5,id,8,'穴',10,x,20,y,40,r);}
  function arc(id,r,start,end) {rows.push(0,'ARC',5,id,8,'軸受',10,600,20,360,40,r,50,start,51,end);}
  function line(id,x,y,u,v) {rows.push(0,'LINE',5,id,8,'軸受',10,x,20,y,11,u,21,v);}
  function polygon(layer,points) {
    rows.push(0,'LWPOLYLINE',8,layer,90,points.length,70,1);
    for(const [x,y] of points) rows.push(10,x,20,y);
  }
  polygon('外形',[[0,90],[90,0],[1110,0],[1200,90],[1200,630],[1110,720],[90,720],[0,630]]);
  const x=next?1000:1090;
  polygon('切欠',[[890,285],[x,285],[x,435],[890,435]]);
  for(const [i,[a,b]] of [[128,130],[128,590],[1072,130],[1072,590]].entries()) {
    circle(i+1,a,b,62);
    circle(i+5,a,b,32);
  }
  circle('A',600,360,next?174:135);
  circle('B',next?325:230,360,38);
  arc('C',238,115,245);
  arc('D',next?238:206,-65,65);
  line('E',next?805:745,551,950,551);
  line('F',300,169,402,169);
  if(next) line('10',402,551,300,551);
  else line('FF',300,551,402,551);
  return [...rows,0,'ENDSEC',0,'EOF',''].join('\n');
}

export function trial(program) {
  const result=compareDrawings(trialDrawing(false),trialDrawing(true),activateCad(program));
  const {change,kinds,colour}=program.plan;
  const checks=[
    [result.same,[2,8,1,9],0],
    [result.added,change==='削除'?[0,0,0,0]:[1,2,1,3],1],
    [result.removed,change==='追加'?[0,0,0,0]:[1,2,1,3],-1],
  ];
  for(const [rows,counts,sign] of checks) for(const [index,label] of shapes.entries()) {
    const group=rows.filter(part=>part.kind===(1<<index));
    if(group.length!==(kinds.includes(label)?counts[index]:0) ||
      (sign && group.some(part=>part.style!==sign*(2+colours.indexOf(colour)))))
      throw Error('見本図面の照合に失敗しました。');
  }
  return result;
}

// Always run the independent verification and the fixed trial before
// reading a selected file. The owner terminates this worker after one reply.
if(typeof WorkerGlobalScope!=='undefined' && self instanceof WorkerGlobalScope) {
  self.onmessage=async({data:{program,files}})=>{
    try {
      const sample=trial(program);
      if(files===null) self.postMessage({result:sample});
      else {
        if(!Array.isArray(files) || files.length!==2) throw Error('図面は2枚選んでください。');
        const old=await readDrawing(files[0]), current=await readDrawing(files[1]);
        self.postMessage({result:compareDrawings(old,current,activateCad(program))});
      }
    } catch(error) { self.postMessage({error:error.message}); }
  };
}
