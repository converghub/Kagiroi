// Keep the native bird's shoulder span, keel, hinge height and mirrored handedness.
// Additional pleats and the narrow return below each wing are real surfaces.
const cityPaper=(()=>{
  const bytes=Uint8Array.from(atob('CRANE_DATA'),c=>c.charCodeAt(0));
  const words=new DataView(bytes.buffer);
  const native=Array.from({length:120},(_,i)=>
    Array.from({length:5},(_,j)=>words.getFloat32(4*(48+i*5+j),true)));
  const points=[],faces=[],tips=[];
  function point(x,y,z,wing=0){
    return points.push([x,y,z,wing])-1;
  }
  function source(i,x=0,y=0,z=0){
    const p=native[i];
    return point(p[0]+x,p[1]+y,p[2]+z);
  }
  const peak=source(0,0,.336,.037),stern=source(4),breast=source(2),keel=source(6);
  const tail=source(19,0,-.78,.148),vane=point(0,.339,.542);
  const brow=source(27,0,-.249,-.106),nape=point(0,1.342,-1.412);
  const chin=source(35,0,.053,-.534),tip=source(38,0,-.046,.192);
  const front=point(0,.055,-.918),root=point(0,.272,-.431),throat=point(0,1.08,-1.578);
  // Paper shade, stock (plain, printed, reverse, gilded, beak, eye),
  // and which of a triangle's three edges share a burnished crease.
  for(const first of [0,60]){
    const side=native[first+51][4];
    const p=(x,y,z)=>point(side*x,y,z);
    const base=i=>source(first+i);
    const yz=([x,y,z])=>[-z,y];
    const xz=([x,y,z])=>[x,z];
    function face(a,b,c,shade,stock=0,edges=0,map){
      const [A,B,C]=[points[a],points[b],points[c]];
      if(map){
        faces.push([a,b,c,[shade,stock,edges],map(A),map(B),map(C)]);
        return;
      }
      // Unfold the small facets isometrically instead of stretching
      // individual fibres along an almost edge-on projection.
      const length=(u,v)=>Math.hypot(u[0]-v[0],u[1]-v[1],u[2]-v[2]);
      const w=length(A,B),m=length(A,C),l=length(B,C);
      const x=(w*w+m*m-l*l)/(2*w),y=Math.sqrt(Math.max(0,m*m-x*x));
      faces.push([a,b,c,[shade,stock,edges],[0,0],[w,0],[x,y]]);
    }
    const lower=base(8),x=native[first+1][0],h=points[breast][1];
    const A=point(x,h,points[breast][2]*.595),B=point(x,h,points[stern][2]*.501);
    face(peak,A,B,.91,0,4);
    face(peak,vane,B,.72,0,12);
    face(peak,A,root,.84,0,2);
    face(keel,breast,lower,.39);
    face(keel,lower,stern,.52);
    face(A,B,lower,.57);
    // Mirrored narrow returns, a recessed valley, and a single trailing point.
    const spine=p(.102,.172,.548),quill=p(.177,-.061,.462);
    face(vane,spine,B,.57);
    face(spine,quill,B,.49);
    face(quill,lower,B,.48);
    face(lower,quill,stern,.51);
    face(vane,spine,tail,.94,0,2);
    face(spine,tail,quill,.65);
    face(quill,stern,tail,.32);
    // Reverse fold at the nape. Avoid a floating head when seen edge-on.
    const shoulder=p(.208,.157,-.864),hollow=p(.149,.177,-.565);
    const temple=p(.084,1.363,-1.567),cheek=p(.097,1.276,-1.871);
    const jaw=p(.066,1.115,-1.84),sill=p(.084,1.102,-1.603);
    const ream=p(.044,1.352,-1.472),lapel=p(.072,1.107,-1.566);
    face(A,lower,shoulder,.5);
    face(lower,front,shoulder,.61);
    face(lower,breast,front,.39);
    face(front,throat,shoulder,.78,0,0,yz);
    face(throat,shoulder,lapel,.75,0,0,yz);
    face(shoulder,lapel,temple,.54,0,0,yz);
    face(shoulder,temple,hollow,.91,0,0,yz);
    face(hollow,temple,ream,.45,0,0,yz);
    face(ream,nape,hollow,1.12,0,1,yz);
    face(hollow,nape,root,1.15,0,9,yz);
    face(root,hollow,A,.48);
    face(hollow,shoulder,A,.46);
    face(nape,ream,brow,.98,0,6,yz);
    face(ream,temple,brow,.98,0,0,yz);
    face(temple,brow,cheek,.92,0,0,yz);
    face(temple,cheek,jaw,.98,5,1,yz);
    face(temple,jaw,sill,.82,0,0,yz);
    face(sill,jaw,chin,.52,0,0,yz);
    face(temple,sill,lapel,.32,0,0,yz);
    face(lapel,sill,throat,.38);
    face(sill,throat,chin,.46);
    const notch=p(.067,1.19,-1.92);
    face(brow,cheek,tip,1.,4,2,yz);
    face(cheek,notch,tip,.8,4,0,yz);
    face(notch,jaw,tip,.53,4,0,yz);
    face(jaw,chin,tip,.72,4,0,yz);
    face(cheek,jaw,notch,.54,0,0,yz);
    // Both sheets rotate on the physical A-B side of the breast.
    // The two opposed sheets taper to the same outer edge at the tip.
    const wing=(x,y,z)=>point(side*x,y,z,side);
    const end=native[first+55],bend=native[first+53];
    const T=wing(Math.abs(end[0])+.113,end[1]-.106,end[2]-.23);
    tips.push(T);
    const W=wing(.714,.423,-.658),E=wing(.763,.154,1.418);
    const C=wing(Math.abs(bend[0]),bend[1]+.168,bend[2]-.201);
    const K=wing(.731,.217,.482);
    const under=i=>{
      const [x,y,z]=points[i];
      return wing(Math.abs(x),y-.019,z+.009);
    };
    const w=under(W),e=under(E),c=under(C),k=under(K);
    const fold=(a,b,c,s,g=0,stock=1)=>face(a,b,c,s,stock,g,xz);
    fold(A,W,C,.73,12);fold(A,C,K,.52);
    fold(A,K,B,.49);fold(B,K,E,.68,2);
    fold(W,T,C,1.11,12);fold(C,T,K,.91,0);fold(K,T,E,.78,0);
    fold(A,w,c,.89);fold(A,c,k,.68);
    fold(A,k,B,.53);fold(B,k,e,.74);
    fold(w,T,c,1.17,4);fold(c,T,k,.98);fold(k,T,e,.77,1);
    fold(A,W,w,.95,0,3);fold(W,T,w,.91,0,3);
    fold(T,E,e,.9,0,2);fold(E,B,e,.76,0,2);
  }
  return {points,faces,tail,vane,tips,axis:points[breast][1],shoulder:Math.abs(native[1][0])};
})();

function cityFlight(b,c){
  const {triangle,beam,spark}=b,{sin,cos,hypot}=Math;
  const {time:t,eye,basis,lens,guide}=c;
  // Angles are relative to the ray through the guide. This compensates for
  // foreshortening during a move from the corner to the centre of the shot.
  const dx=(guide.x-lens[0])*lens[2],dy=(guide.y-lens[1])*lens[3];
  const H=hypot(dx,1),D=hypot(dx,dy,1);
  const depth=guide.depth,unit=depth*lens[2]*guide.span/5.15;
  function vector(a,b,c){
    return [0,1,2].map(i=>a*basis[i]+b*basis[i+3]+c*basis[i+6]);
  }
  const right=vector(1/H,0,-dx/H);
  const up=vector(-dx*dy/H/D,H/D,-dy/H/D);
  const away=vector(dx/D,dy/D,1/D);
  const anchor=eye.map((p,i)=>p+away[i]*depth*D);
  function at(x,y,z) {
    return [0,1,2].map(i=>anchor[i]+unit*(x*right[i]+y*up[i]+z*away[i]));
  }
  // The short powered stroke settles into a glide. No accumulated state:
  // the same playhead, including after a reverse seek, has the same folds.
  function pose(clock,yaw,bank){
    const phase=3.303*clock+.412*sin(1.24*clock);
    const drive=(.5-.5*cos(1.177*clock))**2;
    const lift=.016*sin(.794*clock)-.079*drive*sin(phase+.33);
    const beat=.007+.036*sin(.82*clock)+drive*(.282*sin(phase)-.051*sin(2*phase));
    const pitch=.161+guide.pitch+.038*drive*cos(phase);
    const cs=cos(bank),sn=sin(bank),ca=cos(yaw),sa=sin(yaw),cp=cos(pitch),sp=sin(pitch);
    const hinges=[-1,0,1].map(side=>{
      const angle=side*beat-Math.abs(side)*.052*bank*sin(.79*clock);
      return [cos(angle),sin(angle)];
    });
    return ([a,b,z,wing])=>{
      const [co,si]=hinges[1+wing];
      const offset=b-cityPaper.axis,base=wing*cityPaper.shoulder;
      const h=base+(a-base)*co-offset*si,v=cityPaper.axis+(a-base)*si+offset*co;
      const u=h*cs-v*sn,l=v*cs+h*sn;
      const m=l*cp-z*sp,r=l*sp+z*cp;
      return at(u*ca+r*sa,m+lift,u*sa-r*ca);
    };
  }
  const {yaw,roll}=guide;
  const vertices=cityPaper.points.map(pose(t,yaw,roll));
  for(const [i,j,k,tint,p,q,r] of cityPaper.faces)
    triangle(vertices[i],vertices[j],vertices[k],tint,4,p,q,r);

  // A thin pair of wing vortices and a stronger tail carry the light.
  // Resample the hinge poses at the times the sheets left each filament.
  // The advection is scenery. No spark or thread denotes measured traffic.
  const honey=[1.77,.782,.146],light=[1.93,1.414,.631],amber=[1.41,.497,.064];
  const {tail,vane,tips}=cityPaper,ends=[...tips,tail,vane];
  const far=1.-Math.min(1.,guide.span/.51),length=3.8+9.6*far;
  const power=.81+.16*cos(.779*t);
  const flow=ends.map(id=>[vertices[id]]);
  const count=32;
  for(let i=1;i<=count;i++){
    const f=i/count,past=t-f*.944;
    const turn=yaw+f*(.37*roll+.117*sin(t*.86-2.2*f));
    const previous=pose(past,turn,roll+.114*f*sin(t-3.*f));
    for(let j=0;j<ends.length;j++){
      const p=previous(cityPaper.points[ends[j]]);
      const wing=j<2?2*j-1:0;
      const s=f*length*(j===2?1.15:j===3?.69:1.);
      const bend=f*(.37*sin(4.9*f+t*.75)+wing*.49)-.24*f*f*roll*length;
      const rise=sin(3.5*f)*(.24*wing+.12*cos(t))-.139*s-.11*s*f;
      const x=s*sin(turn)+bend*cos(turn);
      const y=rise+(j===3?.423*sin(4.85*f):.0);
      const z=-s*cos(turn)+bend*sin(turn);
      const delta=[0,0,0];
      let z0=0,dz=0;
      for(let k=0;k<3;k++){
        delta[k]=(x*right[k]+y*up[k]+z*away[k])*unit;
        dz+=delta[k]*basis[k+6];
        z0+=(p[k]-eye[k])*basis[k+6];
      }
      // Foreshortening increases quickly when flying out of the frame.
      // Keep the entire trailing arc in front of the near plane.
      const gain=1/hypot(1,Math.min(0,dz)/(.68*z0));
      flow[j].push(p.map((v,k)=>v+gain*delta[k]));
    }
  }
  for(let j=0;j<ends.length;j++){
    const line=flow[j],wing=j<2;
    const w=unit*(.008+.026*far)*(wing?.71:j===2?1.:.79);
    const intensity=(wing?.69:j===2?1.:.92)*power;
    let side=line[0];
    for(let i=1;i<=count;i++){
      const f=(i-.5)/count,k=1.-f,opacity=intensity*k**1.18;
      const p=line[i-1],q=line[i],width=w*(.49+.58*k);
      const phase=t*2.18+j*1.38-f*9.;
      const part=unit*(.09+.019*j+.067*far)*sin(Math.PI*f)*cos(phase);
      const twist=q.map((v,h)=>v+part*(right[h]*sin(phase*.58)+up[h]));
      beam(p,q,amber,width*5.77,.231*opacity);
      beam(p,q,j===3?light:honey,width*1.34,.79*opacity);
      beam(side,twist,light,width*.514,.635*opacity);
      side=twist;
    }
    spark(line[0],light,w*28.,.94*intensity,1.);
    const sparks=wing?39:62;
    for(let i=0;i<sparks;i++){
      const turns=t*(.88+.13*sin(i*12.1+j))+i*.61803399+j*.453;
      const f=turns-Math.floor(turns),k=f*count,a=Math.floor(k);
      const p=line[a],q=line[a+1],s=k-a;
      const radius=unit*(.016+.29*f+.07*far);
      const offset=sin(19*i+3*j+t),lift=cos(33*i-j+t*.7);
      const dot=p.map((v,h)=>v+s*(q[h]-v)+radius*(right[h]*offset+up[h]*lift));
      const glint=(.57+.41*sin(43*i+t*2.81)**2)*sin(Math.PI*f)**.49;
      const flare=i%11===0;
      spark(dot,flare?light:honey,w*(flare?19.:7.),glint*intensity,flare?1.:0.);
    }
  }
}

function cityPulse(b,c,f) {
  const {beam,spark,polar,trace,mix,random,tau,triangle,quad}=b;
  const {sin,cos,PI,min,max}=Math,t=c.time;
  const {gold,ice,jade,light,rose,copper,ivory}=cityInk;
  // A few embers and physical paper leaves at several depths of field.
  for(let j=0;j<689;j++){
    const a=tau*random(11*j+72),r=3.+15.*random(j+13);
    const p=polar([0.,0.,0.],r,a+t*.018,-5.+((random(j+118)*17+t*(.16+random(j)*.22))%17));
    const intensity=.18+.56*(.5+.5*sin(j*19.07+t*2.61))**4;
    if(j%16===0){
      const q=t*1.4+j*1.97,d=.047+.031*random(j);
      triangle(p,polar(p,d*.69,a+q,d*.22),polar(p,d,a+q+1.5,d*sin(q)),j%3?rose:gold,8);
    }else spark(p,j%8?gold:ivory,.013+.061*random(j*4+73),intensity,j%8?0:1);
  }
  for(const item of f.items){
    const {id,c:center,r,kind,ht:h,affected,intact:u,rise}=item;
    const signal=kind===1?[1.23,.338,.161]:kind===2?rose:ice;
    const present=f.smooth(.7,1,u);
    if(id===f.selected&&!c.film){
      b.ring(center,r*1.58,-.16,gold,.018,.86,92,t*.67,tau*.736);
      spark(polar(center,r*1.58,t*.67,-.16),light,.64,.93,1.);
    }
    if(present>0.) {
      for(let j=0;j<50;j++){
        const k=(j*.02+t*.341)%1,a=k*7.35+.42;
        spark(polar(center,r*(1.09-.24*k),a,h*(.374+.394*k)),j%3?signal:light,
          j%6?.141:.43,present*(.447+.31*sin(t*3.12+j)),j%6?0:1);
      }
    }
    if(!affected||u>=.99999)continue;
    // The path changes sign at the observed gap. Fragments leave a void,
    // then a new group of lights gathers in the recorded recovery order.
    const build=rise>0.,edge=1.-f.smooth(.876,.99999,u);
    const heat=sin(u*PI),level=h*(-.24+1.34*u);
    const fade=build?f.smooth(0.,.054,u):1.-f.smooth(.206,.313,f.progress);
    const count=f.paired?623:136;
    if(fade>.001)for(let j=0;j<count;j++){
      const x=random(j+33),y=random(j+75),z=random(j+693);
      const a=tau*x+t*(build?.762:-.392),k=(y+t*.72)%1;
      const d=build?1-k:k;
      const angle=a+d*(2.3+z*3.);
      const far=r*(.554+z*.71+d*d*(build?3.27:1.45));
      const h0=(build?.332:1.253)*d*h;
      const pos=polar(center,far,angle,level+(z-.417)*1.97+h0);
      const opacity=edge*fade*sin(PI*d)**.46;
      const ink=j%9===0?light:j%3===0?gold:signal;
      const w=(.022+z*.074)*opacity;
      spark(pos,ink,w*(j%17?2.13:10.),opacity,j%17?0:1);
      if(j%3===1){
        const dir=angle+t*1.36,arb=polar(pos,w,dir,w*y);
        quad(pos,arb,polar(arb,w,dir+.62,-w*1.3),polar(pos,w,dir+.62,-w*1.3),ink,2);
      }
      if(j%11===4){
        const q=polar(pos,w*4.,angle+PI*.5,w*1.47);
        beam(pos,q,ink,.0075,opacity*.87);
      }
    }
    if(build&&heat>.012){
      for(let j=0;j<(f.paired?17:5);j++){
        const arc=(x)=>polar(center,r*(.56+3.69*x),j*3.05+t*.61+1.64*x,
          level+sin(4.*x)*(.57+random(j+351))-1.3*x);
        const x=1-(random(3*j)+t*.681)%1;
        const tone=j%4?gold:signal;
        trace(41,arc,tone,.0085,.26*heat);
        trace(13,k=>arc(x*.894+k*.104),tone,.0162,.86*heat);
        spark(arc(x*.894),light,.336,heat,1);
      }
    }
    if(u<.239){
      const k=1.-f.smooth(.0,.23,u);
      for(let j=0;j<75;j++){
        const a=t*.43+tau*random(j+id),y=sin(a*4.53)*.185;
        spark(polar(center,r*(.73+.06*sin(a*2.)),a,y),signal,.107,k*.81);
      }
    }
  }
  if(f.link>.001){
    // The only crossing in the inner district. It is visible exactly while
    // both members have a common protection domain in this projection.
    for(let j=-11;j<=11;j++){
      const at=x=>[6.7*(x-.5),.16+(.728+.041*j)*sin(x*PI)+.046*sin(2.*PI*x+.36*t),
        (1.449+.056*j)*sin(x*PI*2)+.024*j+.163*cos(PI*x+t*.22)];
      const color=j%2===0?gold:[1.23,.536,.092];
      trace(78,at,color,.012+.005*(j%3===0),f.link*(j%3?.31:.72));
      for(let i=0;i<6;i++){
        const v=(i*.164+random(j*62+i)+t*(j%2?.24:-.327)+39)%1;
        spark(at(v),color,.13+.19*random(i+j*23),f.link*.99,i%3?0:1);
      }
    }
  }
  if(f.supervisor) {
    const a=1.-f.collapse+f.smooth(.48,.94,f.progress);
    for(let i=0;i<3;i++){
      b.ring([0,0,0],2.4+i*.22,6.53+i*.21,gold,.034,.965,64,t+i,PI*(.11+1.4*a));
      spark(polar([0,0,0],2.4+i*.22,t+i,6.53+i*.21),light,.74,.94,1.);
    }
  }
}
