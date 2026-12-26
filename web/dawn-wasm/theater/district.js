// The outer city is scenery. Only the towers on the inner platforms are
// selectable processes. Their state and height also drive the 2D renderer.
function cityShapes() {
  // Grow typed storage directly. Rebuilding an array of boxed numbers for
  // a large city could otherwise require several copies of the GPU buffer.
  let faces=new Float32Array(9216),used=0,actor=0,height=1,center=[0,0,0];
  const beams=[],dots=[],tau=2*Math.PI;
  function source(slot=0,p=[0,0,0],h=1){actor=slot;center=p;height=h}
  function pivot(a,b,c,d=c){
    if(!actor)return still;
    const x=(a[0]+b[0]+c[0]+d[0])*.25,y=(a[1]+b[1]+c[1]+d[1])*.25,z=(a[2]+b[2]+c[2]+d[2])*.25;
    const rank=Math.min(.99,Math.max(.01,.244+.583*(y-center[1])/height+.142*random(x+z*2.)));
    return [x,y,z,actor+rank];
  }
  const still=[0,0,0,0];
  const {sin,cos,hypot,floor}=Math;
  const random=i=>{const v=sin(i*187.281+72.43)*12596.121;return v-floor(v)};
  const polar=(p,r,a,y=0)=>[p[0]+cos(a)*r,p[1]+y,p[2]+sin(a)*r];
  const mix=(p,q,t)=>[0,1,2].map(i=>p[i]+(q[i]-p[i])*t);
  const scale=(p,t)=>[p[0]*t,p[1]*t,p[2]*t];
  function triangle(a,b,c,col,k=0,u=[0,0],v=[0,1],w=[1,1],block=pivot(a,b,c)){
    const x=b[0]-a[0],y=b[1]-a[1],z=b[2]-a[2],i=c[0]-a[0],j=c[1]-a[1],m=c[2]-a[2];
    const nx=y*m-z*j,ny=z*i-x*m,nz=x*j-y*i;
    if(nx*nx+ny*ny+nz*nz<1e-16)return;
    if(faces.length<used+48){
      const next=new Float32Array(faces.length*2);
      next.set(faces);faces=next;
    }
    function point(p,t){
      faces[used++]=p[0];faces[used++]=p[1];faces[used++]=p[2];
      faces[used++]=nx;faces[used++]=ny;faces[used++]=nz;
      faces[used++]=col[0];faces[used++]=col[1];faces[used++]=col[2];
      faces[used++]=t[0];faces[used++]=t[1];faces[used++]=k;
      faces[used++]=block[0];faces[used++]=block[1];faces[used++]=block[2];faces[used++]=block[3];
    }
    point(a,u);point(b,v);point(c,w);
  }
  function quad(a,b,c,d,col,k=0,w=1,h=1,offset=0){
    const u=[offset,0],v=[offset+w,0],s=[offset+w,h],t=[offset,h];
    const block=pivot(a,b,c,d);
    triangle(a,b,c,col,k,u,v,s,block);triangle(a,c,d,col,k,u,s,t,block);
  }
  // A frustum with its physical panel width retained for window spacing.
  function shell(p,y,h,r,R,col,k=0,n=10,a=0,cap=true){
    const top=[p[0],p[1]+y+h,p[2]],w=2*1.02*r*sin(Math.PI/n);
    let lower=polar(p,r,a,y),higher=polar(p,R,a,y+h);
    for(let i=1;i<=n;i++){
      const angle=a+tau*i/n,b=polar(p,r,angle,y),c=polar(p,R,angle,y+h);
      quad(lower,b,c,higher,col,k,w,h,w*i);
      if(cap&&R>0)triangle(top,c,higher,col,k===1?0:k);
      lower=b;higher=c;
    }
  }
  function beam(a,b,c,w=.014,alpha=1){
    beams.push(a[0],a[1],a[2],b[0],b[1],b[2],c[0],c[1],c[2],alpha,w);
  }
  function spark(p,c,w=.13,alpha=1,shape=0){
    dots.push(p[0],p[1],p[2],c[0],c[1],c[2],alpha,w,shape);
  }
  function trace(n,path,c,w,alpha=1){
    let a=path(0);
    for(let i=1;i<=n;i++){
      const b=path(i/n);
      beam(a,b,c,w,alpha);a=b;
    }
  }
  function ring(p,r,h,c,w=.016,alpha=1,n=72,start=0,arc=tau){
    trace(n,t=>polar(p,r,start+t*arc,h),c,w,alpha);
  }
  return {get mesh(){return faces.subarray(0,used)},source,beams,dots,tau,random,polar,mix,scale,triangle,quad,shell,beam,spark,trace,ring};
}

// The two foreground structures have different outlines. The larger one
// fans out into vertical sails, the archives have stepped, recessed stacks.
const cityInk={
  light:[1.31,1.22,.932],gold:[1.28,.857,.321],copper:[.867,.534,.216],steel:[.37,.521,.568],
  slate:[.154,.216,.269],glass:[.23,.472,.523],blue:[.069,.594,.789],ice:[.248,.958,.934],
  ivory:[1.,.974,.919],jade:[.981,.251,.111],rose:[.978,.221,.15],black:[.072,.126,.162]
};

// A strip follows a meridian in radius, height and half width. Caps, front,
// side reveals and inner faces are separate solids, even seen from below.
function cityPylon(b,p,dir,points,body,side,material=0) {
  const {quad}=b,cs=Math.cos(dir),sn=Math.sin(dir);
  let last;
  for(const [r,y,w,d,x=0] of points){
    const point=(z,t)=>[p[0]+cs*z-sn*(t+x),p[1]+y,p[2]+sn*z+cs*(t+x)];
    const q=[point(r,-w),point(r,w),point(r-d,w*.69),point(r-d,-w*.69)];
    if(last){
      for(let i=0;i<4;i++){
        const j=(i+1)%4;
        quad(last[i],last[j],q[j],q[i],i===0?body:side,i===0?material:5,w*2,Math.abs(q[0][1]-last[0][1]));
      }
    }else quad(...q,side,5);
    last=q;
  }
  quad(...last,side,5);
}

function cityFret(b,p,r,h,size,turn,ink,n,filigree) {
  // Each crown is built of paired segmented circuit rails and folded plates.
  const {tau,polar,random,quad}=b;
  const at=(a,x,y)=>polar(p,r+x*size,a,h+y*size+.117*Math.sin(a+turn)*r);
  function tile(angle,from,to,lo,hi,y,c,m=5){
    quad(at(angle+from,lo,y),at(angle+to,lo,y),at(angle+to,hi,y),at(angle+from,hi,y),
      c,m,r*(to-from),size*(hi-lo));
  }
  for(let i=0;i<n;i++){
    const u=turn+tau*i/n,v=tau/n,a=random(i+12);
    const hole=i%11===1;
    for(const j of [-1,.9]){
      if(hole)continue;
      const w=(i%3===0?.176:.081);
      tile(u,0,v,j,j+w,0,ink);
      quad(at(u,j,0),at(u+v,j,0),at(u+v,j,-.116),at(u,j,-.116),ink,5);
    }
    if(hole)continue;
    if(i%2===0||filigree)tile(u,0,.083*v,-.96,1.,.012,ink);
    if(a>.29){
      tile(u,.151*v,.977*v,-.47,.21,.018,ink,6);
      if(filigree){
        tile(u,.136*v,.65*v,.47,.644,.01,ink);
        tile(u,.136*v,.2*v,.18,.48,.014,ink);
      }
    }
    if(i%11===0){
      tile(u,-.39*v,.39*v,1.12,1.59,-.161,cityInk.ivory);
      tile(u,-.15*v,.15*v,.746,2.14,-.19,ink);
    }
  }
}

function cityTerrace(b,p,r,y,theme,detail,seed) {
  const {tau,polar,random,shell,quad,triangle}=b;
  const {ivory,slate,copper,steel,black}=cityInk;
  const n=detail?64:24;
  shell(p,y-r*.113,r*.052,r*.76,r*.954,slate,5,n,0,false);
  shell(p,y-r*.062,r*.02,r*.953,r*1.011,copper,5,n,0,false);
  shell(p,y-r*.046,r*.055,r*1.011,r,ivory,0,n);
  shell(p,y+r*.012,r*.008,r*.986,r*.99,copper,5,n,0,false);
  for(let i=0;i<n;i++) {
    const a=tau*i/n,v=tau/n;
    const at=(x,h,dr=1)=>polar(p,r*dr,a+x*v,y+h*r);
    const color=i%8===0?copper:steel;
    quad(at(.04,-.049,1.008),at(1,-.049,1.008),at(1,-.081,.937),at(.04,-.081,.937),color,5);
    if(detail){
      quad(at(0,.047,.988),at(1,.047,.988),at(1,.055,.988),at(0,.055,.988),copper,5);
      quad(at(0,.021,.988),at(.049,.021,.988),at(.049,.055,.988),at(0,.055,.988),slate,5);
      if(i%4===0)quad(at(0,.033,.988),at(1,.033,.988),at(1,.038,.988),at(0,.038,.988),copper,5);
    }
    const drop=random(i+seed);
    // The suspended crimson banners terminate in individual square leaves.
    if(i%7===0||drop>.949){
      const depth=.12+drop*.38;
      quad(at(.046,-.018,1.013),at(.328,-.018,1.013),
        at(.341,-depth*.82,1.03),at(.071,-depth,1.03),theme,9,.24,depth);
      if(detail)for(let j=0;j<32;j++){
        const dx=.123+random(j+89+i)*.351;
        const h=-depth*(.65+random(j+seed+i)**2*.89);
        const w=.013+.082*random(j+40);
        const m=1.02+.043*random(j-i);
        quad(at(dx,h,m),at(dx+w,h,m),at(dx+w,h-w*.11,m),at(dx,h-w*.11,m),j%8?theme:copper,8);
      }
    }
    if(drop<.49)continue;
    // Small plane trees at the rail for a readable change of scale.
    const trunk=at(.55,.017,.901),h=.014+random(i+542)*.032;
    const l=at(.493,h+.043,.905);
    triangle(trunk,at(.662,.012,.905),l,black,0);
    if(!detail)continue;
    for(let j=0;j<12;j++){
      const half=.097+random(i+j)*.217,s=.286+.49*random(i*12+j);
      const v=h+.015+.026*random(i+j+16),d=.884+.063*random(64*j+i);
      const pigment=j%4?[.72+.26*random(i+j),.115+.174*random(i+j*4),.071]:[.966,.466,.107];
      const top=at(s,v+.02,d);
      const left=at(s-half,v,d),right=at(s+half,v+.004,d);
      const out=at(s,v-.016,d+.026);
      triangle(top,left,out,pigment,8);
      triangle(top,out,right,pigment,8);
      triangle(left,at(s,v,d-.028),right,pigment,8);
    }
  }
}

function citySpire(b,item,detail){
  const {c:p,r,ht:h,kind}=item;
  const {ivory,glass,copper,slate,steel,black,gold}=cityInk;
  const {shell,polar,tau,random,quad,triangle}=b;
  const archive=kind===1,red=kind===2;
  const signal=archive?[1.,.473,.265]:red?[.956,.228,.217]:[.123,.865,.817];
  const metal=archive?[.89,.518,.197]:copper;
  const porcelain=archive?[1.016,.921,.807]:ivory;
  const n=detail?48:18,rad=archive?1.07:.92;
  const skin=(y,next,a,z,c,k=0,top=false,count=n)=>
    shell(p,y*h,(next-y)*h,a*r*rad,z*r*rad,c,k,count,0,top);
  // A continuous glass organ with vaulted galleries, visible from both
  // sides of the viaduct. Slender lower keels disappear into cloud.
  skin(-1.25,-.558,.026,.201,steel,5);
  skin(-.569,-.212,.202,.382,ivory);
  skin(-.226,.039,.374,.657,glass,1);
  skin(.019,.236,.718,.623,glass,1);
  skin(.216,.431,.604,.685,glass,1);
  skin(.421,.627,.614,.371,glass,1);
  skin(.617,.862,.37,.179,metal,5);
  skin(.847,1.182,.172,.002,porcelain,0);
  for(const [at,start,end] of [
    [-.252,.371,.423],[-.14,.471,.557],[-.06,.626,.85],[.15,.66,.703],[.243,.69,.834],
    [.376,.684,.812],[.479,.583,.703],[.558,.471,.586],[.69,.317,.394],[.741,.279,.335]
  ]) {
    skin(at,at+.012,start,end,slate,5);
    skin(at+.011,at+.023,end,end*.977,metal,5);
    skin(at+.022,at+.041,end*.985,start,porcelain,0);
  }
  if(archive)for(const v of [.191,.272,.526]){
    const w=v<.3?.979:.831;
    skin(v-.048,v,w*.777,w,porcelain);
    skin(v-.004,v+.008,w,w,metal,5,true);
    skin(v+.008,v+.037,w*.967,w*.84,porcelain);
  }
  const levels=archive?[.045,.357]:[.024,.405];
  for(let j=0;j<2;j++){
    const deck=r*(j===0?1.354:(archive?1.08:.964));
    cityTerrace(b,p,deck,h*levels[j],red?steel:[.71,.039,.031],detail&&j===0,j*367+item.id);
  }
  const count=detail?(archive?14:11):7;
  for(let i=0;i<count;i++){
    const a=tau*i/count+(archive?.21:.08);
    const scale=archive?.912:1.;
    const length=scale*(.128*random(i*27+6)+(i%3?.909:1.032));
    const blade=(v,col=porcelain,side=metal,k=0)=>{
      const pts=v.map(([u,y,w,d,offset=0])=>[u*r*rad,h*y,w*r,d*r,offset*r]);
      cityPylon(b,p,a,pts,col,side,k);
    };
    blade([[.15,-.95,.004,.026],[.297,-.349,.06,.034],[.491,-.193,.089,.061],
      [.75,-.102,.077,.079],[1.154,-.023,.067,.127],[1.272,.015,.039,.052]]);
    blade([[.99,.012,.124,.203],[.789,.114,.074,.1],[.716,.201,.061,.092],
      [.739,.292,.047,.087],[.876,.362,.063,.095],[.958,.38,.058,.116]]);
    blade([[.791,.397,.133,.123,.017],[.598,.536,.097,.113,.038],
      [.453,.68,.079,.099,.074],[.338,.819,.047,.088,.101],
      [.224,length,.002,.002,.097]]);
    if(detail){
      blade([[.374,-.29,.013,.019],[.61,-.129,.021,.038],[1.007,-.058,.019,.036],[1.239,-.011,.018,.074]],metal,slate,5);
      blade([[.543,.522,.039,.033],[.919,.598,.021,.031],[1.12,.65,.004,.011]],metal,metal,5);
      blade([[.393,.711,.024,.031],[.351,.811,.015,.017],[.271,length-.019,.001,.001]],metal,metal,5);
      const t=polar(p,r*.586,a+.123,h*.416);
      shell(t,0,h*(.247+random(i)*.268),.031*r,.002*r,steel,5,5);
    }
    const x=polar(p,r*.594,a,.52*h),y=polar(p,r*1.061,a+.054,.59*h);
    const tip=polar(p,r*1.204,a+.129,.618*h),z=polar(p,r*.86,a-.044,.546*h);
    triangle(x,y,tip,porcelain);triangle(z,x,tip,metal,5);
  }
  if(detail) {
    cityFret(b,p,1.315*r,.839*h,.11*r,.02,metal,108,true);
    cityFret(b,p,.822*r,.696*h,.062*r,1.77,signal,72,false);
    // A spiral bus wraps the core. Fine punched patterns are analytic.
    const at=(t,k)=>polar(p,r*(1.09-.24*t),t*tau*1.17+.42,h*(.36+.394*t+k));
    for(let i=0;i<152;i++){
      const t=i/152,u=(i+1)/152;
      quad(at(t,0),at(u,0),at(u,.023),at(t,.023),signal,6,.092,.152,t*14.);
      quad(at(t,.022),at(u,.022),at(u,.026),at(t,.026),gold,5);
    }
  }
}

function cityDistrict(b,f) {
  // Only actors on the inner arc own recorded states. Assign their
  // fragments to stable slots; animation is applied by both GPU passes.
  for(let i=0;i<f.items.length;i++) {
    const item=f.items[i];
    b.source(i+1,item.c,item.ht);
    citySpire(b,item,f.paired||f.items.length<5);
  }
}

// Distant switches, rail bridges and the address bands overhead are
// architectural context. None of them reports a packet, PID or live link.
function cityHorizon(b){
  const {shell,polar,tau,random,quad,mix,triangle}=b;
  const {ivory,slate,copper,ice,glass,steel}=cityInk;
  const {PI,sin,cos}=Math;
  const origin=[0,0,0];
  function stop(p,r,tall,near){
    const h=tall*(.29+.85*random(r+p[0]));
    const at=p[1],n=near?18:9;
    const row=(y,z,s,t,c,k=0,top=false)=>shell(p,r*y,r*(z-y),r*s,r*t,c,k,n,0,top);
    row(-3,-.55,.073,.192,ivory);
    row(-.55,-.123,.191,.663,slate,5);
    row(-.137,-.068,.698,1.029,copper,5);
    row(-.07,.021,1.03,1.,ivory,0,true);
    row(.01,.24,.441,.336,glass,1);
    row(.217,.253,.52,.51,ivory,0,true);
    row(.252,.51,.44,.18,copper,5);
    row(.503,.5+h,.19,.006,ivory);
    const count=near?9:5;
    for(let j=0;j<count;j++){
      const a=j*tau/count;
      const pt=polar(p,r*.304,a,.17*r);
      const e=polar(p,.984*r,a,-r*.046);
      triangle(polar(p,r*.178,a,-r*.72),e,polar(p,r*.193,a+.64,-r*.46),ivory);
      if(!near)continue;
      shell(pt,.034*r,h*.88*r,.089*r,.004*r,ivory,0,4,a);
      const base=polar(p,r*.254,a,-r*.92);
      const wide=polar(p,r*.504,a+.142,-r*.253);
      triangle(base,wide,e,copper,5);
      if(j%3)continue;
      const strip=(offset,y)=>polar(p,r*1.026,a+offset,y*r);
      quad(strip(.0,0),strip(.043,0),strip(.043,-.28),strip(.0,-.357),[.68,.081,.052],9);
    }
    if(near)cityFret(b,p,r*.756,h*r*.71,.04*r,at,copper,36,false);
  }
  function bridge(p,q,width){
    const x=q[0]-p[0],z=q[2]-p[2],l=Math.hypot(x,z);
    function curve(t,w,y){
      const k=width*w+Math.sin(t*PI)*l*.138;
      return [p[0]+x*t-k*z/l,p[1]+(q[1]-p[1])*t+width*(y+.21*Math.sin(t*PI)),p[2]+z*t+k*x/l];
    }
    const count=Math.max(9,Math.floor(l*.9));
    for(let j=0;j<count;j++){
      const a=j/count,v=(j+1)/count;
      quad(curve(a,-1,0),curve(a,1,0),curve(v,1,0),curve(v,-1,0),ivory,0,2*width,l/count);
      for(const side of [-1,1]){
        const p=curve(a,side,0),q=curve(v,side,0);
        quad(p,q,curve(v,side,-.54),curve(a,side,-.54),ivory,0,l/count,width*.54);
        quad(p,q,curve(v,side,.18),curve(a,side,.18),copper,5);
      }
      if(j%9===2){
        const pt=curve(a,0.,-.34);
        shell(pt,-1.73*width,1.67*width,.12*width,1.276*width,slate,5,5);
      }
    }
  }
  for(let belt=0;belt<4;belt++){
    const n=[13,19,38,61][belt],d=[28,43,72,115][belt];
    const stops=[];
    for(let j=0;j<n;j++){
      const a=tau*j/n+.34*belt+.16*(random(j+37)-.5);
      const h=-2.8+random(j+36*belt+3)*4.1+1.28*sin(4*a-.51*belt);
      const p=polar(origin,d*(.89+.31*random(j+53*belt)),a,h);
      const s=1.42+random(j+481*belt)**2*2.68;
      stop(p,s,.38+random(14*j+537)*1.91,belt===0);
      stops.push(p);
    }
    for(let i=0;i<n;i++){
      if(random(i*24+78)<.32)continue;
      bridge(stops[i],stops[(i+1)%n],.19+.047*belt);
    }
  }
  // Broad orbital planes: groups of perforated tiles and open air gaps.
  // Their radius is deliberately larger than the inhabited district.
  const ring=(r,a,h)=>[9.91+r*cos(a),h+sin(a-1.7)*.046*r,-7.99+r*sin(a)];
  for(let i=0;i<8;i++){
    const r=14.5+i*.771,h=7.89+.114*i;
    for(let k=0;k<235;k++){
      const seed=419*i+k;
      if(random(seed+72)<(i===2||i===6?.084:.518))continue;
      const a=tau*k/235+.028*i,end=a+tau/235*.976;
      const w=i===7?.04:.13+.532*random(seed+16);
      const tint=i===2||i===4?[1.071,.922,.76]:[1.,1.012,.993];
      quad(ring(r,a,h),ring(r,end,h),ring(r+w,end,h),ring(r+w,a,h),tint,10,r*tau/235,w,1.35*k);
      if(k%8===0){
        const gap=ring(r+w+.287,a,h);
        triangle(ring(r+w,a,h),ring(r+w,end,h),gap,copper,5);
      }
    }
  }
  for(let i=0;i<620;i++){
    const a=tau*random(i+71),r=13.4+random(i*7+76)*10.42;
    const h=7.3+random(i+16)*2.05,w=.053+random(i+43)*.192;
    quad(ring(r,a,h),ring(r+w,a,h),ring(r+w,a+.005,h),ring(r,a+.005,h),i%4?ivory:copper,10);
  }
}

// Near station. Two open galleries and a bridge pass close to the lens.
function cityTerminal(b) {
  const {shell,polar,random,tau,quad,triangle}=b;
  const {ivory,steel,slate,black,glass,copper}=cityInk;
  const p=[-5.25,.0,8.543];
  const floors=[[-.84,1.63],[.654,1.854],[2.61,1.69]];
  const trim=[.78,.416,.138],tile=[.806,.83,.797];
  const at=(a,r,y)=>polar(p,r,a,y);
  const curve=(y,r,h,R,k,col,cap=false)=>shell(p,y,h,r,R,col,k,64,0,cap);
  curve(-9.73,.075,7.19,.617,0,tile);
  curve(-2.61,.611,1.76,1.032,1,glass);
  curve(-.98,.799,3.61,.857,1,[.342,.398,.411]);
  curve(.71,.861,.329,.852,5,slate);
  curve(1.833,.863,.11,.928,5,trim);
  for(let j=0;j<12;j++){
    const a=tau*j/12+.081;
    cityPylon(b,p,a,[ [.269,-7.76,.006,.03],[.713,-2.69,.096,.136],[.918,-2.11,.096,.188],
      [1.327,-1.27,.124,.113],[1.688,-.977,.052,.242] ],tile,trim);
    for(let i=0;i<2;i++){
      const [y,r]=floors[i],[u,s]=floors[i+1];
      cityPylon(b,p,a,[[r*.88,y,.164,.181],[r*.744,y+.19,.116,.171],[1.081,y+.722,.06,.08],
        [1.291,u-.383,.09,.118],[s*.927,u-.118,.127,.116] ],tile,trim);
      cityPylon(b,p,a+.19,[[r*.699,y,.01,.02],[.944,y+.551,.04,.026],[.947,u-.19,.028,.025],
        [s*.738,u-.133,.01,.141] ],trim,slate,5);
    }
  }
  for(const [y,r] of floors){
    curve(y-.313,.877,.13,r*.89,5,slate);
    curve(y-.23,r*.839,.071,r,5,trim);
    curve(y-.157,r,.136,r*.996,0,tile,true);
    curve(y-.027,r*.997,.022,r*1.002,5,trim);
    curve(y-.143,r*1.001,.008,r*1.001,5,copper);
    for(let j=0;j<96;j++){
      const a=tau*j/96,v=tau/96;
      const plate=(u,h,w=0)=>at(a+u*v,r+w,y+h);
      for(const h of [.046,.091,.174])
        quad(plate(0,h),plate(1,h),plate(1,h+.011),plate(0,h+.011),trim,5);
      const pt=plate(.0,0);
      shell(pt,-.028,.206,.01,.008,trim,5,5);
      if(j%4)continue;
      const base=plate(0,.171);
      shell(base,0,.038,.016,.022,black,0,7);
      shell(base,.039,.034,.022,.006,copper,5,7);
    }
    // Flying secondary arches stop short of the outer rim.
    for(let i=0;i<36;i++){
      const a=tau*i/36;
      cityPylon(b,p,a,[[1.20,y-.498,.009,.038],[1.37,y-.272,.023,.088],[r*.944,y-.184,.022,.127]],
        trim,black,5);
    }
  }
  // A roof of inset optics on the station keeps the top from looking blank.
  for(let i=0;i<13;i++){
    const r=1.06-i*.061,h=.023*Math.sin(i*.376);
    curve(2.62+h,r,.021,r*.982,5,i%4?slate:trim,true);
  }
  curve(2.635,.41,.123,.342,1,glass,true);
  curve(2.749,.346,.031,.31,5,trim,true);
  curve(2.784,.306,.124,.01,1,steel,true);
  for(let j=0;j<11;j++){
    // Gold ginkgo brocades hang from the upper parapet.
    const a=tau*j/11+.326,h=.54+random(j+47)*.79;
    const point=(x,y)=>at(a+.143*x,1.708+.129*y+.017*Math.sin(x*7.+.63*y),2.75-y*h);
    for(let k=0;k<6;k++)for(let m=0;m<3;m++){
      const x=k/6,y=m/3,q=x+1/6,z=y+1/3;
      const uv=(i,j)=>[i,j*h*2.5];
      const color=[.725,.051,.062];
      b.triangle(point(x,y),point(q,y),point(q,z),color,11,uv(x,y),uv(q,y),uv(q,z));
      b.triangle(point(x,y),point(q,z),point(x,z),color,11,uv(x,y),uv(q,z),uv(x,z));
    }
  }
  // A raised, curved pedestrian bridge carries a row of red plane trees.
  const path=(s,v,h)=>[p[0]+.56+.93*s+3.07*s*s+v,p[1]+.628-1.03*s+h,p[2]+1.55+15.43*s];
  for(let j=0;j<46;j++){
    const a=j/46,q=(j+1)/46;
    quad(path(a,-.41,0),path(a,.41,0),path(q,.41,0),path(q,-.41,0),tile,0);
    for(const s of [-.41,.41]){
      quad(path(a,s,-.185),path(a,s,0),path(q,s,0),path(q,s,-.185),ivory,0);
      for(const h of [.064,.128])quad(path(a,s,h),path(q,s,h),path(q,s,h+.011),path(a,s,h+.011),trim,5);
      shell(path(a,s,0),0,.142,.012,.012,slate,5,5);
    }
    if(j%3===0){
      const trunk=path(a,.27,.0);
      const high=.175+.125*random(j);
      shell(trunk,0,high,.012,.007,black,0,6);
      for(let i=0;i<44;i++){
        const a=tau*random(i+6*j),r=.15*random(i*13+j),h=high+.05*random(i+9*j);
        const q=polar(trunk,r,a,h),hue=[.83+.16*random(i),.11+.224*random(i+76),.066];
        triangle(q,polar(q,.084,a,.064),polar(q,.098,a+1.3,-.011),hue,8);
        triangle(q,polar(q,.08,a,-.04),polar(q,.044,a+1.6,.049),hue,8);
      }
    }
  }
}
