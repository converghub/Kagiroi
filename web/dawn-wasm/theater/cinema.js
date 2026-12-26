// One metric projection shared by the session viewer and the F4 archive.
function cityGroup([id,n,ticks],active,label) {
  return {id,n,ticks,label,kind:active?2:id===3?1:0,
    ht:1.18+Math.min(4.4,.26*Math.log2(ticks+1)+.18*Math.sqrt(n))};
}

// The timeline is authoritative for both rendering paths. A disappearance
// order, join or timestamp is never inferred from an animation.
function cityFrame(model,progress){
  const {cos,sin,PI,min,max}=Math;
  function smooth(a,b,x){const f=max(0,min(1,(x-a)/(b-a)));return f*f*(3-2*f)}
  const paired=model.kind==='joint',n=model.towers.length;
  const collapse=smooth(.045,.24,progress),vm=model.kind==='vm';
  const common=1-collapse+smooth(.47,.92,progress);
  const items=model.towers.map((item,i)=>{
    const front=i===0&&n!==2,a=-PI/2+(i-1)*2*PI/max(n-1,1);
    const c=paired?[item.id===2?-3.35:3.35,0,0]:n===2?[i?3.35:-3.35,0,0]:
      front?[0,0,0]:[5.46*cos(a),0,5.46*sin(a)];
    // At full span each deck extends 1.354 radii from its axis.
    const r=paired?1.78:front?1.28:min(1.01,10/max(n,1));
    const affected=paired||vm||model.tasks.includes(item.id);
    const start=paired?.44+item.order*.24:.43;
    const rise=smooth(start,start+(paired?.23:.48),progress);
    return {...item,c,r,affected,rise,intact:affected?1-collapse+rise:1};
  });
  const linked=paired&&(progress<.24?!model.joined:model.joined);
  const link=linked?min(items[0].intact,items[1].intact):0;
  const fingerprint=JSON.stringify([paired,link,vm?common:1,
    items.map(v=>[v.id,v.ht,v.intact,v.kind])]);
  return {items,paired,vm,common,progress,smooth,collapse,link,fingerprint,selected:model.selected,
    supervisor:model.kind==='worker'||model.kind==='attached'};
}

// A shallow turn while the bird fills the frame, then two opposite
// banks. A little pitch in the rear view separates the head and tail.
function cityGlide(ease){
  const right=ease(.44,2.41),dive=ease(2.41,3.53),climb=ease(3.53,4.77);
  const sweep=ease(4.77,7.44),bank=ease(7.55,9.95);
  const cross=ease(10.32,13.62),roll=ease(13.62,15.47),swing=ease(16.94,19.71);
  const settle=ease(19.71,22.);
  const turn=-.652-.036*right-.059*dive-.284*climb+1.517*sweep-1.088*bank+1.314*cross-.168*roll-1.23*swing+.185*settle;
  const lift=(.282+.11*ease(15.81,17.81))*ease(.6,2.22)*(1.-ease(19.34,21.71));
  return {
    turn,
    bank:-.383-.253*right+.243*dive-.26*climb+1.019*sweep-.822*bank+1.004*cross-.182*roll-.903*swing+.15*settle,
    elevation:.004+lift*Math.exp(-4.2*turn*turn)
  };
}

// Moving from a high bank, through the first recovery and back to the pair.
// Time is in seconds of the visual presentation, not wall time of a fault.
function cityShot(t) {
  const ease=(a,b)=>{const v=Math.max(0,Math.min(1,(t-a)/(b-a)));return v*v*(3-2*v)};
  const launch=ease(0,5.9),reveal=ease(4.9,15.8),returning=ease(14.7,22);
  const overhead=ease(4.46,7.85)-ease(7.85,11.07);
  const skim=ease(8.12,10.78)-ease(11.3,14.39);
  const crown=ease(10.76,14.63)-ease(14.63,18.29);
  const rise=ease(16.4,19.77)-ease(19.77,23.34);
  const rush=ease(.26,3.8);
  const pitch=ease(2.79,4.42)-ease(4.42,6.9);
  const progress=.043*ease(2.5,4.7)+.208*ease(4.62,7.53)+.181*ease(7.52,9.24)+
    .24*ease(9.24,12.7)+.241*ease(12.7,16.5);
  return {
    pull:ease(.19,2.16)-.21*ease(17.3,22.),
    // Reach the exact terminal value used by both playback controllers.
    progress:t<16.5?progress:1.-.087*(1.-ease(16.5,19.2)),
    yaw:-.895+.43*launch+.682*reveal-.61*returning-.139*pitch-.133*overhead+.17*crown,
    tilt:.019+.156*launch-.18*reveal+.093*returning+.061*pitch+.62*overhead-.237*skim-.061*crown+.226*rise,
    roll:.012-.12*pitch-.188*overhead+.116*skim-.135*crown+.097*rise,
    distance:14.29+2.56*launch-2.55*reveal+1.39*returning-2.46*pitch-5.66*overhead-3.97*skim-2.13*crown+2.15*rise,
    look:.62+1.95*launch-.74*reveal+.12*returning+1.04*pitch-3.29*overhead-1.26*skim+.67*crown+.56*rise,
    arc:1.39*ease(7.2,10.4)-2.82*ease(11.5,13.8)+1.43*ease(15.,18.),
    shift:.72-.22*launch+.025*crown+.061*returning,
    lighting:.98-.882*ease(4.78,7.77)+.902*ease(9.37,16.52),
    x:.213+.218*rush+.254*reveal-.385*returning+.063*pitch-.126*overhead-.11*skim+.057*crown,
    y:.201+.101*rush-.06*reveal+.018*returning+.152*pitch+.199*overhead-.032*skim+.05*crown-.08*rise,
    size:.704-.548*rush+.204*returning+.033*pitch-.081*overhead-.061*skim+.037*crown+.092*rise,
    slip:2.13*(ease(7.91,9.58)-ease(9.58,11.24)),
    ...cityGlide(ease)
  };
}

function cityCamera(view,frame,aim,time,pixels){
  const {W,H,height,center,small,short}=view,{sin,cos,min,max,pow}=Math;
  const paired=frame.paired,shot=aim.shot;
  const free=aim.yaw,side=paired?1.:.83;
  const yaw=shot?shot.yaw:free;
  const tilt=shot?shot.tilt:aim.tilt-.21;
  const roll=shot?shot.roll:0.;
  const travel=(paired?16.41:20.37)/pow(aim.zoom,.43);
  // Widen the lens for the end of a zoom-out instead of backing into
  // the first belt of buildings outside the map.
  const d=shot?shot.distance/side:min(20.37,travel);
  const focus=[shot?shot.slip+shot.arc*(frame.items[0].order===1?1.:-1.):0.,shot?shot.look:paired?2.91:2.46,0.];
  const x=cos(yaw),z=sin(yaw),u=cos(tilt),v=sin(tilt);
  const r=[x,0.,-z],up=[-z*v,u,-x*v],fw=[-z*u,-v,-x*u];
  const eye=fw.map((q,i)=>focus[i]-d*q);
  const right=r.map((q,i)=>q*cos(roll)+up[i]*sin(roll));
  const north=up.map((q,i)=>q*cos(roll)-r[i]*sin(roll));
  const basis=[...right,...north,...fw];
  const focal=shot?min(W*1.076,H*1.104):
    min(W*(paired?1.206:1.105),height*(paired?1.49:1.46),H*1.156)*pow(aim.zoom,.57)*d/travel;
  const lens=[shot?shot.shift:.5,shot?.5:1-center/H,W/focal,H/focal];
  const guide={
    depth:shot?min(3.1,.28*d):min(2.48,.22*d),span:shot?shot.size:small?.333:min(.247,H/W*.433),
    x:shot?shot.x:.468+.037*sin(.53*time),
    y:shot?shot.y:lens[1]-(short?.16:small?.177:.224)+.014*sin(time*1.5),
    pitch:shot?shot.elevation:.031,yaw:shot?shot.turn:.592,roll:shot?shot.bank:.319
  };
  function direction(p){
    const h=p[0]*fw[0]+p[1]*fw[1]+p[2]*fw[2];
    const a=focal/max(.081,h);
    return [W*lens[0]+a*(right[0]*p[0]+right[1]*p[1]+right[2]*p[2]),
      H*(1-lens[1])-a*(north[0]*p[0]+north[1]*p[1]+north[2]*p[2]),h,a];
  }
  const project=p=>direction(p.map((q,i)=>q-eye[i]));
  const [sx,sy,depth]=direction(citySun);
  const sun=[sx/W,1-sy/H],valid=depth>.08&&sun.every(q=>q>0&&q<1);
  const day=shot?max(.025,shot.lighting):.968;
  const pull=shot?shot.pull:1.;
  const aperture=[(1.-pull)/guide.depth+pull/d,shot?.004+.0025*pull:.0023];
  return {basis,eye,lens,day,guide,sun,time,project,pixels,aperture,film:!!shot,strength:valid?day:0.};
}

function cityCinema(surface,wake) {
  const canvas=document.getElementById('depth'),root=document.getElementById('sky');
  let gl,light,sky,stage,failed=false;
  function reset(){
    canvas.hidden=true;root.classList.remove('deep');
    canvas.dataset.renderer='canvas2d';light=sky=stage=null;
    failed=true;
  }
  function init(){
    gl=canvas.getContext('webgl2',{alpha:false,depth:false,antialias:false,stencil:false});
    if(!gl){reset();return}
    light=cityLight(gl);sky=citySky(gl,light,wake);stage=cityStage(gl,light);
  }
  canvas.addEventListener('webglcontextlost',event=>{event.preventDefault();reset();wake()});
  canvas.addEventListener('webglcontextrestored',()=>{failed=false;wake()});
  return function render(view,frame,aim,time){
    if(failed)return;
    try{
      const w=surface.width,h=surface.height;
      if(canvas.width!==w||canvas.height!==h){canvas.width=w;canvas.height=h}
      if(!light)init();
      if(!stage||gl.isContextLost())return;
      const c=cityCamera(view,frame,aim,time,[w,h]);
      light.start(w,h);sky(c);stage(c,frame);light.finish(c.sun,c.strength,c.aperture);
      canvas.hidden=false;canvas.dataset.renderer='webgl2';root.classList.add('deep');
      return c;
    }catch(e){
      reset();console.warn('立体図を簡易描画で続行します。',e);
    }
  };
}
