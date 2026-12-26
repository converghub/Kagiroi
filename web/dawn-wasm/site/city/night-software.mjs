// Project the native meshes in browsers without WebGL2. The canvas is
// cached until the camera moves. Only the lamps, wires and facades that
// contribute at this resolution need individual paths.
const { min,max,round,abs,floor,ceil,hypot }=Math;
const data=a=>new Int16Array(a.buffer,a.byteOffset,a.byteLength/2);
const position=(a,i)=>[a[i]/128,a[i+1]/128,a[i+2]/128];
const visible=(p,w,h)=>p && p.x>-10 && p.x<w+10 && p.y>-10 && p.y<h+10;

function surface(g,cam,mesh,fast) {
  const {width:w,height:h,project}=cam;
  const {indices,vertices}=mesh.opaque,points=data(vertices);
  const tris=[],mapped=new Map();
  function sample(id) {
    if(!mapped.has(id)) mapped.set(id,project(position(points,id*8)));
    return mapped.get(id);
  }
  // Lamps and blossom clusters have many small triangles. Represent
  // distant ones by their native light and leaf centres.
  for(let i=0;i<indices.length;i+=3) {
    const a=indices[i]*16, kind=vertices[a+11];
    if(kind===14 || (fast && (kind===5 || kind===11))) continue;
    const p=sample(indices[i]),q=sample(indices[i+1]),r=sample(indices[i+2]);
    if(!p || !q || !r || !(visible(p,w,h)||visible(q,w,h)||visible(r,w,h)))continue;
    const area=abs((p.x-q.x)*(p.y-r.y)-(p.y-q.y)*(p.x-r.x));
    if(area<(fast?2.4:.36))continue;
    tris.push({p,q,r,z:(p.depth+q.depth+r.depth)/3,
      color:kind===13?'#ffc96b':kind===15?'#283153':
        'rgb('+[8,9,10].map(k=>min(255,vertices[a+k]*2)).join(',')+')'});
  }
  const boxes=data(mesh.boxes);
  for(let i=0;i<boxes.length;i+=12) {
    const p=project(position(boxes,i));
    if(!visible(p,w,h))continue;
    const kind=mesh.boxes[2*i+15];
    const x=p.scale*max(boxes[i+3],boxes[i+5])/512;
    const y=p.scale*boxes[i+4]/512;
    if(x*y < (fast?13:1.6) || p.depth<.9 || (kind!==11 && (x>w*.31||y>h*.46)))continue;
    const color='rgb('+[12,13,14].map(k=>min(255,round(mesh.boxes[2*i+k]*1.84))).join(',')+')';
    tris.push({p,z:p.depth,color,x,y});
  }
  for (const a of tris.sort((a,b)=>b.z-a.z)) {
    g.fillStyle=a.color;
    if(a.q) {
      g.beginPath();g.moveTo(a.p.x,a.p.y);g.lineTo(a.q.x,a.q.y);g.lineTo(a.r.x,a.r.y);
      g.closePath();g.fill();
    } else g.fillRect(a.p.x-a.x/2,a.p.y-a.y/2,a.x,a.y);
  }
}

function strands(g,cam,mesh,fast) {
  const {width:w,height:h,project}=cam;
  const values=data(mesh.lines),groups=new Map();
  const step=fast?30:10;
  for(let i=0;i<values.length;i+=step) {
    const p=project(position(values,i)),q=project(position(values,i+3));
    if (!p||!q||!(visible(p,w,h)||visible(q,w,h)) || hypot(q.x-p.x,q.y-p.y)>w*.86)continue;
    const color=[12,13,14].map(k=>min(255,(mesh.lines[2*i+k]>>4)*32+6)).join(',');
    const width=min(8,max(.65,round((values[i+8]&65535)/2048*(p.scale+q.scale)/2)));
    const opacity=(width<1?.21:.64)*min(1,60/p.depth);
    const key=width+'/'+color+'/'+floor(opacity*7);
    if(!groups.has(key))groups.set(key,{path:new Path2D(),width,color,opacity});
    const {path}=groups.get(key);path.moveTo(p.x,p.y);path.lineTo(q.x,q.y);
  }
  for(const {path,width,color,opacity} of groups.values()) {
    g.lineWidth=width;
    g.strokeStyle='rgba('+color+','+opacity+')';
    g.stroke(path);
  }
  const points=data(mesh.dots);
  for(let i=0;i<points.length;i+=fast?24:6) {
    const p=project(position(points,i));
    if(!visible(p,w,h))continue;
    const size=min(46,max(1,ceil(p.scale*points[i+3]/1024)));
    const color=mesh.dots[i*2+8]>91?'255,158,72':'63,193,255';
    if(size>4) {
      const light=g.createRadialGradient(p.x,p.y,0,p.x,p.y,size);
      light.addColorStop(0,'rgba('+color+',.94)');
      light.addColorStop(1,'rgba('+color+',0)');
      g.fillStyle=light;
      g.fillRect(p.x-size,p.y-size,2*size,2*size);
    }
    g.fillStyle='rgba('+color+',.68)';
    g.fillRect(p.x-size*.18,p.y-size*.18,max(1,size*.36),max(1,size*.36));
  }
}

export function paintSoftware(g,cam,layers,fast) {
  const {width:w,height:h}=cam;
  const center=layers[0].network.center;
  const p=cam.project(center);
  const x=p?.x??w/2,y=p?.y??h/2;
  const sky=g.createRadialGradient(x,y,1,x,y,max(w,h)*.84);
  sky.addColorStop(0,'#0d4fbb');sky.addColorStop(.38,'#07285b');sky.addColorStop(1,'#010820');
  g.fillStyle=sky;g.fillRect(0,0,w,h);
  for(const mesh of layers)surface(g,cam,mesh,fast);
  g.save();g.globalCompositeOperation='lighter';
  for(const mesh of layers)strands(g,cam,mesh,fast);
  if(p&&p.scale*center[3]<max(w,h)) {
    const r=p.scale*center[3];
    const light=g.createRadialGradient(x,y,0,x,y,r);
    light.addColorStop(0,'#135abe6a');light.addColorStop(.74,'#4388f759');light.addColorStop(1,'#70ffffdd');
    g.fillStyle=light;g.beginPath();g.arc(x,y,r,0,Math.PI*2);g.fill();
  }
  g.restore();
}
