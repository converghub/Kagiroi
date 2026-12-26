// Perspective geometry for the standalone viewer. The camera, crane,
// ornaments and spacing are illustrations. No edge is labelled as IPC.
// Rebuilding changes vertices, not pixels from a recorded screen.
function cityScene(surface,wake) {
  const cinema=cityCinema(surface,wake);
  const g=surface.getContext('2d');
  const {sin,cos,PI,hypot,min,max,round,sqrt}=Math, circle=PI*2;
  const clamp=(x,lo=0,hi=1)=>max(lo,min(x,hi));
  function smooth(a,b,v) {
    const t=clamp((v-a)/(b-a));return t*t*(3-2*t);
  }
  function rand(n){const d=sin(n*797.294+37.15)*17298;return d-Math.floor(d)}
  const polar=(c,r,angle,h=0)=>[c[0]+r*cos(angle),c[1]+h,c[2]+r*sin(angle)];
  const mix=(a,b,t)=>a.map((x,i)=>x+(b[i]-x)*t);
  let W=0,H=0,px=1,terrain=null,hits=[];
  const origin=[0,0,0],ink='#134566',paper='#fcfffd';
  const tones=[
    ['#0e4877','#187bb3','#48bddb','#9bf1ef','#ecfffb'],
    ['#0a595f','#0c8c8d','#50cec1','#bcf1d7','#f2fff6'],
    ['#b14b25','#ec6c38','#ffa547','#ffdf8c','#fff9dc'],
    ['#69373a','#b35265','#ea7581','#ffb2a2','#fff0db']
  ];
  function line(points,color,width=1) {
    g.beginPath();g.moveTo(points[0][0],points[0][1]);
    for(let i=1;i<points.length;i++)g.lineTo(points[i][0],points[i][1]);
    g.strokeStyle=color;g.lineWidth=width;g.stroke();
  }
  function face(points,color,edge=null,size=.7) {
    g.beginPath();g.moveTo(points[0][0],points[0][1]);
    for(let i=1;i<points.length;i++)g.lineTo(points[i][0],points[i][1]);
    g.closePath();g.fillStyle=color;g.fill();
    if(edge){g.strokeStyle=edge;g.lineWidth=size;g.stroke()}
  }
  function dot([x,y],r,color) {
    g.fillStyle=color;g.beginPath();g.arc(x,y,max(.4,r),0,circle);g.fill();
  }
  function glow([x,y],r,color) {
    r=max(1,r);const c=g.createRadialGradient(x,y,0,x,y,r);
    c.addColorStop(0,color);c.addColorStop(1,color.slice(0,7)+'00');
    g.fillStyle=c;g.fillRect(x-r,y-r,r*2,r*2);
  }
  function sky() {
    if(terrain){g.drawImage(terrain,0,0,W,H);return}
    terrain=document.createElement('canvas');
    terrain.width=surface.width;terrain.height=surface.height;
    const bg=g.createLinearGradient(0,0,0,H);
    for(const pair of [[0,'#abe4f6'],[.34,'#fbfaf2'],[.51,'#ffe9c8'],[.57,'#d3f6f8'],[.83,'#95dbec'],[1,'#ebfbff']])
      bg.addColorStop(...pair);
    g.fillStyle=bg;g.fillRect(0,0,W,H);
    const unit=min(W,H),sun=[W*.72,H*.35];
    glow(sun,unit*.4,'#fff7cc');dot(sun,unit*.065,'#fffdf0');
    for(let i=0;i<49;i++) {
      const x=rand(i+60)*W,y=(.24+rand(i)*.25)*H,dx=(.02+rand(i*17)*.38)*W;
      line([[x-dx,y],[x,y],[x+dx*.12,y-1]],'#ffffff70',1+i%3);
    }
    for(let row=0;row<3;row++){
      const base=H*(.453+row*.056),size=unit/122;
      for(let n=0,x=-10;x<W;n++) {
        const k=300*row+n,r=rand(k)*size*2+2;
        const island=sin(x*.018+row*14)*.5+sin(x*.036+2.8)*.25+.65;
        const top=base-size*(.4+rand(k*2)*.95)*max(1,7*island+25*rand(k*.319)**20);
        g.fillStyle=['#b9d8e030','#83c6d53b','#439faf34'][row];
        g.fillRect(x,top,r,base-top);
        g.fillRect(x+r*.3,top-r*.3,r*.4,r*.3);
        if(n%4===0)line([[x+r/2,top],[x+r/2,top-r*2]],'#659bbf55');
        g.fillStyle='#ffffff74';g.fillRect(x+r*.62,top,r*.28,base-top);
        x+=r+1;
      }
      const fog=g.createLinearGradient(0,base-45,0,base+30);
      fog.addColorStop(0,'#f2fffe00');fog.addColorStop(.7,'#efffffda');fog.addColorStop(1,'#efffff00');
      g.fillStyle=fog;g.fillRect(0,base-45,W,75);
    }
    for(let n=0;n<390;n++) {
      const x=W*rand(n),y=H*(.58+rand(n+340)*.41);
      line([[x,y],[x+W*rand(n*32)*.06,y]],'#e9ffff99',1.2);
    }
    terrain.getContext('2d').drawImage(surface,0,0);
  }
  function draw(model,camera,t,progress) {
    const w=round(surface.clientWidth),h=round(surface.clientHeight);
    if(w<2||h<2)return;
    const ratio=min(2,devicePixelRatio, sqrt(8847360/(w*h)));
    if(W!==w||H!==h||px!==ratio) {
      W=w;H=h;px=ratio;surface.width=round(W*px);surface.height=round(H*px);terrain=null;
    }
    g.setTransform(px,0,0,px,0,0);g.lineJoin='round';g.lineCap='round';
    hits=[];
    const small=W<=680,short=H<=580,paired=model.kind==='joint',n=model.towers.length;
    const cy=cos(camera.yaw),sy=sin(camera.yaw),ct=cos(camera.tilt),st=sin(camera.tilt);
    const head=short?48:small?114:95,tail=short?87:small?203:W<=880?217:169;
    const height=max(100,H-head-tail);
    const frame=cityFrame(model,progress);
    const {common,collapse,vm,supervisor,selected}=frame;
    const labels=[],e=frame.items.map(v=>({...v,paint:tones[v.kind]}));
    const center=head+height*.52;
    const c=cinema({W,H,height,center,small,short},frame,camera,t);
    if(c){
      g.clearRect(0,0,W,H);
      if(camera.shot)return;
      const towerHits=[];
      for(const item of e){
        const {id,c:origin,ht,intact,r,paint}=item;
        const base=c.project([origin[0],-.65,origin[2]]);
        const top=c.project([origin[0],ht*intact+(intact>.966?1.23:.42),origin[2]]);
        const focus=id===selected,contrast=focus?'#ffb869':item.kind===1?'#79f4dd':'#a7eaff';
        labels.push({item,tip:top,contrast,focus});
        towerHits.push({id,x:base[0],y:top[1],width:r*base[3]+6,bottom:base[1],depth:base[2]});
      }
      hits.push(...towerHits.sort((a,b)=>b.depth-a.depth));
    }else{
      sky();
      const scale=min(W/(paired?15:19),height/(paired?11.5:13.8))*camera.zoom;
      const eye=34;
      // All vertices, including a full tower's antenna and the outer loops,
      // stay farther than the near plane at both zoom stops.
      function point(v){
        const x=v[0]*cy-v[2]*sy,z=v[0]*sy+v[2]*cy,y=v[1]-2.25;
        const d=z*ct+y*st,k=eye*scale/(eye-d);
        return [W*.5+x*k,center-(y*ct-z*st)*k,d,k];
      }
      function ring(c,r,col,width=1,start=0,end=circle,steps=90) {
        const list=[];
        for(let i=0;i<=steps;i++)list.push(point(polar(c,r,start+i*(end-start)/steps)));
        line(list,col,width);
      }
      function block(c,r,lo,hi,colors,sides=8,rot=0,top=1,ribs=false) {
        const a=[],b=[];
        for(let i=0;i<sides;i++){
          const theta=circle*i/sides+rot;
          a.push(point(polar(c,r,theta,lo)));b.push(point(polar(c,r*top,theta,hi)));
        }
        const front=[];
        for(let j=0;j<sides;j++){
          const k=(j+1)%sides,l=a[j],m=a[k],q=b[j];
          if((m[0]-l[0])*(q[1]-l[1])-(m[1]-l[1])*(q[0]-l[0])<=0) continue;
          front.push([l[2]+m[2],j,k]);
        }
        front.sort((x,y)=>x[0]-y[0]);
        for(const [,j,k] of front){
          const angle=circle*(j+.5)/sides+rot;
          const shade=clamp(round(1.4+1.5*cos(angle+2)),0,3);
          face([a[j],a[k],b[k],b[j]],colors[shade],colors[shade],.6);
          if(ribs) {
            const v=mix(a[j],a[k],.11),w=mix(b[j],b[k],.11);
            line([v,w],'#ffffffa0',1.1);
            if((j+lo)%3<1)line([mix(v,w,.42),mix(v,w,.81)],colors[4],1.9);
          }
        }
        // The horizontal upper face is visible only below the eye.
        if(c[1]+hi<2.25+eye*st)face(b,colors[4],colors[2],.7);
      }
      const water=['#358eb5','#5ec3d5','#96dce5','#bef2e9','#e9fcf8'];
      const rim=['#176b96','#4bacbf','#6acee5','#a5efee','#f9fff8'];
      const centerY=[0,-.44,0];
      for(let i=0;i<6;i++)ring(centerY,9.7+i*.88,'#ffffffa5',i===1?1.8:.9);
      for(let i=0;i<18;i++){
        const angle=circle*i/18+t*.025;
        ring(centerY,9.71,'#42a2b967',2,angle,angle+.15,7);
        dot(point(polar(centerY,10.58,angle)),1.7,'#ffffff');
      }
      block(origin,8.05,-1.8,-1.15,rim,44,0,1.09);
      block(origin,8.73,-1.13,-.87,tones[0],44);
      block(origin,8.83,-.87,-.71,water,44);
      ring([0,-.76,0],8.81,'#edffff',2);
      for(const r of [1.6,2,3.6,3.7,5.6,5.75,6.95,7,7.78,8.6])
        ring([0,-.67,0],r,'#448fb755',r===7.78?2:.85);
      for(let i=0;i<62;i++) {
        const a=circle*i/62;
        line([point(polar(origin,i%3?7.95:7.15,a,-.66)),point(polar(origin,8.5,a,-.66))],i%3?'#82c9d455':'#5698bfa6',1);
      }
      const actors=[];
      function add(c,paint){actors.push([point(c)[2],paint])}
      function bridge(a,b,arc,col,w){
        const chain=[];
        for(let i=0;i<=32;i++){
          const f=i/32,p=mix(a,b,f);p[1]+=arc*4*f*(1-f);chain.push(point(p));
        }
        line(chain,'#ffffffca',w+1.8);line(chain,col,w);
      }
      for(let i=0;i<(paired?50:25);i++) {
        const a=circle*i/(paired?50:25),r=7.32+rand(i)*.76;
        const c=polar(origin,r,a,-.65),ht=(.28+rand(i*74)**3*1.84)*(vm?common:1);
        if(ht<.04)continue;
        add(c,()=>{
          block(c,.23+rand(i*7)*.12,0,ht,rim,6,.2,.89);
          block(c,.26,ht*.72,ht*.77,tones[i%2],6,.2);
          if(i%5===0)line([point(polar(c,0,0,ht)),point(polar(c,0,0,ht+.47))],'#43afc1',1.2);
        });
      }
      // During an interrupted desktop return the whole district lights
      // back up. A worker reconnection never changes a guest tower.
      if(paired) {
        const intensity=frame.link;
        if(intensity>.03){
          g.save();g.globalAlpha=intensity;
          for(const dir of [-1,0,1]){
            const [a,b]=e.map(v=>[v.c[0],1.1,dir*.5]);
            bridge(a,b,1.4-dir*.18,dir===0?'#eb803b':'#2ba1a6',max(1,scale*.083));
          }
          g.restore();
        }
      } else for(const b of e.slice(1)) {
        line([point([0,-.61,0]),point([b.c[0],-.61,b.c[2]])],'#68bbca7e',2);
      }
      function district(item){
        const {id,c,paint,r,intact,ht,affected,rise}=item,focus=id===selected;
        const screen=point(c),contrast=focus?'#ed6e31':paint[1];
        block(c,1.34*r,-.68,-.23,tones[item.kind],10,.15);
        block(c,1.38*r,-.23,-.14,rim,10,.15);
        ring(c,1.23*r,contrast,focus?2:1);
        if(focus)ring(c,1.46*r,'#f67741',2.2,t*.5,t*.5+4.1);
        const levels=paired?14:9;
        for(let j=0;j<levels;j++){
          const f=j/levels,on=smooth(f*.7,f*.7+.3,intact);
          if(on<.01)continue;
          const level=ht/levels,base=j*level;
          const rad=r*(1.02-.14*f-.14*Math.floor(f*3));
          const rot=(j%4)*.013+.09+(1-on)*1.8;
          block(c,rad,base,base+level*.81*on,paint,8,rot,.989,true);
          block(c,rad*(j%4===1?1.18:1.03),base+level*.81*on,base+level*.98*on,water,8,rot,1.02);
        }
        const tip=point([c[0],ht+.95,c[2]]);
        if(intact>.975) {
          block(c,r*.45,ht-.08,ht+.42,paint,8,.1,.58);
          const upper=[c[0],ht+.3,c[2]];
          line([point(upper),tip],contrast,1.9);
          ring(upper,r*.85,paint[1],1.3);
          ring(upper,r*1.05,'#ffffff',2,t*.6,t*.6+4.15);
          glow(tip,focus?27:13,paint[3]);
          dot(tip,focus?6:4,contrast);dot(tip,2,'#fffcea');
        }
        if(affected&&progress>.025&&progress<.94&&intact<.99) {
          // A layer only reappears after its incoming fragments reach it.
          const leaving=progress<.32,amount=leaving?collapse:1-rise;
          const energy=leaving?sin(PI*collapse):sin(PI*rise);
          const base=[c[0],.06,c[2]];
          ring(base,r*.96,'#ff8756',2);
          g.save();g.globalAlpha=clamp(.1+energy);
          for(let i=0;i<(paired?96:27);i++) {
            const theta=circle*rand(i*13+id*41);
            const radial=(r+amount*(1.6+4*rand(i*19)))*(.65+.48*rand(i*23));
            const h=.24+ht*rand(i*3+1)*intact+sin(PI*amount)*(2.62*rand(i*31)+.44);
            const q=polar(c,radial,theta,h),a=point(q);
            if(!leaving) {
              const end=point(polar(c,r*.8,theta,max(.1,h*.66)));
              line([a,mix(a,end,clamp(.09+.68*rise))],i%3?'#ffffffce':'#f4ae46',i%3?1:2);
            }
            const size=.042+.11*rand(i*18+3);
            face([a,point(polar(q,size,theta+t,hypot(size,.06))),point(polar(q,size*1.6,theta+2,-size))],
              i%4?paint[i%4]:'#ff7933',paper,.38);
          }
          glow(point([c[0],ht*intact,c[2]]),scale*1.4,'#fff7bcb8');g.restore();
        }
        const base=point([c[0],-.5,c[2]]);
        const upper=point([c[0],ht*intact+.68,c[2]]);
        hits.push({id,x:base[0],y:upper[1],width:r*screen[3]+7,bottom:base[1]});
        labels.push({item,screen,tip:upper,contrast,focus});
      }
      e.forEach(item=>add(item.c,()=>district(item)));
      if(supervisor){
        const center=[0,6.4,0],u=1-collapse+smooth(.48,.94,progress);
        for(let i=0;i<3;i++)ring(center,2.4+i*.21,'#f58234',1.8,t+i+PI*(1-u),t+i+PI*(.1+u));
        dot(point(polar(center,2.6,t)),6,'#f47228');
      }
      actors.sort((a,b)=>a[0]-b[0]);for(const [,paint] of actors)paint();
      // Folded paper with a rigid body and two independently hinged wings.
      const crane=[(paired?1:2.4)*sin(t*.4),1.48+.3*sin(t*1.7),8.39+.4*cos(t*.8)];
      const bank=.16*sin(t*.8),wing=.58+.3*sin(t*2.15);
      function fold(x,y,z) {
        const X=x*.94-z*.34,Z=z*.94+x*.34;
        return point([crane[0]+X*cos(bank)-y*sin(bank),crane[1]+y*cos(bank)+X*sin(bank),crane[2]+Z]);
      }
      // Follow the camera as the crane circles; the view is local to the flight.
      const q=crane[0],u=crane[2];crane[0]=q*cy+u*sy;crane[2]=-q*sy+u*cy;
      for(let i=-1;i<=1;i+=2) {
        const trail=Array.from({length:19},(_,j)=>point([crane[0]+.13*i-j*.065,crane[1]-.06+sin(j*.24)*.11,crane[2]+1+j*.24]));
        line(trail,'#ffffffcc',1.35);
      }
      const back=fold(0,0,.64),front=fold(0,.04,-.66),spine=fold(0,.41,0);
      face([back,fold(-.1,.95,1.34),spine],'#fa6429',paper);
      for(const k of [-1,1]) {
        const root=fold(.21*k,.07,.15),outer=fold(1.86*k*cos(wing),1.86*sin(wing),.3),hinge=fold(.72*k,.31,.18);
        face([back,root,outer],'#da4122',paper);
        face([root,front,outer],k<0?'#ff8935':'#ffc354',paper);
        face([hinge,front,outer],k<0?'#ffe185':'#ff883b',paper);
        face([back,root,spine],'#e15026',paper);
        face([root,spine,front],'#ffb749',paper);
      }
      const beak=fold(0,.86,-1.29);
      face([spine,front,beak],'#f7792a',paper);
      face([beak,fold(0,1.04,-1.44),fold(.09,.73,-1.63)],'#b83b30',paper);
    }
    // Prioritize the selected tower, then the two resident services.
    const used=[];
    labels.sort((a,b)=>b.focus-a.focus||a.item.id-b.item.id);
    for(const {item,tip,contrast,focus} of labels) {
      const {id,label}=item;
      if(!focus && !paired && small && id>3)continue;
      g.font='600 '+(small?10:focus?14:12)+'px -apple-system, system-ui, sans-serif';
      const width=g.measureText(label).width+22,ht=small?22:26;
      const x=clamp(tip[0]-width/2,8,W-width-8);
      for(const offset of [-ht-13,-2*ht-18,12,-3*ht-18]){
        const y=tip[1]+offset;
        if(y<head-6||y>H-tail-ht||used.some(b=>b.x<x+width+3&&x<b.x+b.w+3&&y<b.y+ht+4&&b.y<y+ht+4))continue;
        if(!small&&((x<W*.39&&y<145)||(x+width>W-272&&y<132)))continue;
        used.push({x,y,w:width});
        line([tip,[x+width/2,y+(offset>0?0:ht)]],contrast,1.5);
        g.beginPath();g.roundRect(x,y,width,ht,ht/2);
        g.fillStyle=c?'#09223cdf':focus?ink:'#ffffffed';g.fill();g.strokeStyle=c?contrast:focus?'#fafef9':contrast;g.lineWidth=1;g.stroke();
        g.fillStyle=c||focus?paper:ink;g.fillText(label,x+11,y+ht*.68);
        hits.push({id,x:x+width/2,y,width:width/2,bottom:y+ht});break;
      }
    }
  }
  function pick(x,y) {
    for(let i=hits.length-1;i>=0;i--){
      const r=hits[i];
      if(Math.abs(x-r.x)<=r.width && y>=r.y && y<=r.bottom)return r.id;
    }
  }
  return {draw,pick};
}
