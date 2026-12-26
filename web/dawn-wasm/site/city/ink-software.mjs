// Canvas fallback. Project selected rows of the very same C++ grids and
// strands; no substitute city, pre-rendered still image or synthetic traffic.
function position(data,i) {
  return [data[i]/128,data[i+1]/128,data[i+2]/128-88];
}

function draw(g,path,color,line=0) {
  if (path.some(p => !p)) return;
  g.beginPath();
  g.moveTo(path[0].x,path[0].y);
  for (let j=1; j<path.length; j++) g.lineTo(path[j].x,path[j].y);
  if (line) {
    g.lineWidth=line;
    g.strokeStyle=color;
    g.stroke();
  } else {
    g.fillStyle=color;
    g.fill();
  }
}

function strip(g, a,b, ink) {
  const n=a.length-1;
  draw(g,[a[0],a[n],b[n],b[0]],ink?'#211922':'#c17220');
  for(let i=0;i<=n;i++)
    draw(g,[a[i],b[i]],i===0 || i===n ? '#e6af47' : i%3 ? '#81572b' : '#ffc454', .78);
}

export function makeSoftware(mesh) {
  const {grids,surfaces,lines}=mesh;
  const decks=[],strands=[];
  let base=0;
  for(let i=0; i<grids.length; i+=2) {
    const rows=grids[i], columns=grids[i+1], kind=surfaces[base+3];
    if (kind!==27 && kind!==0) {
      const grid=[];
      for (let y=0;y<=rows;y++) {
        const row=[];
        for(let x=0;x<=columns;x++) row.push(position(surfaces,base+10*(y*(columns+1)+x)));
        grid.push(row);
      }
      decks.push({kind,grid});
    }
    base+=10*(rows+1)*(columns+1);
  }
  const coords=new Int16Array(lines.buffer,lines.byteOffset,lines.byteLength/2);
  for (let i=0; i<lines.length; i+=24) {
    const kind=lines[i+11], size=coords[i/2+3];
    if ((kind===13 && size>=150) || kind===17 || (kind===14 && size>0) || (kind===15 && i%528===0)) {
      const color='rgba('+[8,9,10].map(k=>Math.min(255,lines[i+k]*2)).join(',')+',.70)';
      strands.push({a:position(coords,i/2),b:position(coords,i/2+6),color});
    }
  }
  const boxes=new Int16Array(mesh.boxes.buffer,mesh.boxes.byteOffset,mesh.boxes.length/2);
  const supports=[];
  for(let i=0;i<boxes.length;i+=10) {
    const a=position(boxes,i), high=boxes[i+5]/8192;
    if(high<.03) continue;
    a[1]-=high;
    supports.push({a,b:[a[0],a[1]+2*high,a[2]],width:boxes[i+4]/4096,
      ink:mesh.boxes[i*2+16]<80});
  }
  return function paint(g,cam,recorded,moving) {
    const {width,height,project}=cam;
    const gradient=g.createLinearGradient(0,0,0,height);
    gradient.addColorStop(0,recorded?'#dcd5cc':'#f7d3a6');
    gradient.addColorStop(.57,'#fffaf1');
    gradient.addColorStop(1,recorded?'#bab5b4':'#dfd5db');
    g.fillStyle=gradient;
    g.fillRect(0,0,width,height);
    const plan=[];
    for(const {kind,grid} of decks) {
      if(kind===24) {
        const rim=grid.map(row=>project(row[1]));
        if (!rim[0] || !rim[Math.floor(rim.length/2)]) continue;
        plan.push({depth:rim[0].depth,run() {
          draw(g,rim,'#342120');
          draw(g,rim,'#f7be55',1.69);
          const ring=grid.map(row=>project(row[0]));
          draw(g,ring,'#ffcf5c',1.01);
          for(let i=0;i<ring.length;i+=2) draw(g,[rim[i],ring[i]],'#e1ac54',.83);
        }});
      } else if (kind===25) {
        const north=grid[0][0],south=grid[0].at(-1);
        const globe=project(north.map((n,i)=>(n+south[i])*.5));
        if (!globe) continue;
        const {x,y,depth,scale}=globe;
        const radius=Math.abs(north[1]-south[1])*.5*scale;
        plan.push({depth,run() {
          const glow=g.createRadialGradient(x-radius*.38,y-radius*.4,1,x,y,radius);
          glow.addColorStop(0,'#adeeff');glow.addColorStop(.79,'#104ca9');glow.addColorStop(1,'#72d7f9');
          g.fillStyle=glow;
          g.beginPath();g.arc(x,y,radius,0,Math.PI*2);g.fill();
          for(let i=0;i<grid.length;i+=8) draw(g,grid[i].map(project),'#89daff',.61);
        }});
      } else {
        let last=null;
        const step=moving?2:1;
        for(let j=0;j<grid.length;j+=step) {
          const a=last, b=grid[j].map(project);
          last=b;
          if (!a || !a[0] || !b[0]) continue;
          const visible = p => p && p.x>-width*.3 && p.x<width*1.3 && p.y>-height*.3 && p.y<height*1.3;
          if (!a.some(visible) && !b.some(visible)) continue;
          plan.push({depth:(a[0].depth+b[0].depth)/2,run:()=>strip(g,a,b,kind===23)});
        }
      }
    }
    for(let j=0;j<supports.length;j+=moving?5:1) {
      const post=supports[j],a=project(post.a),b=project(post.b);
      if (!a || !b || a.x<0 || a.x>width || a.y<0 || a.y>height) continue;
      plan.push({depth:a.depth,run:()=>draw(g,[a,b],post.ink?'#211c20':'#cc8329',Math.max(.76,a.scale*post.width))});
    }
    for(let j=0;j<strands.length;j+=moving?3:1) {
      const line=strands[j],a=project(line.a),b=project(line.b);
      if (!a || !b || a.x<0 || a.x>width || a.y<0 || a.y>height) continue;
      plan.push({depth:(a.depth+b.depth)/2,run:()=>draw(g,[a,b],line.color,.86)});
    }
    plan.sort((a,b)=>b.depth-a.depth);
    for (const item of plan) item.run();
  };
}
