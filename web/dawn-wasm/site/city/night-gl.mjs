import { BOX_STRIDE, nightBoxes } from '../spatial/facade.mjs';
import { transfers } from './night-transfers.mjs';
import { illumination } from '../spatial/lighting.mjs';
import { outerWorld } from '../spatial/expanse.mjs';
import { footprint, strandVertex, strandFragment } from '../spatial/filter.mjs';
import { clusters, frustum, gather, visible } from '../spatial/cull.mjs';

// Draw the C++ geometry of the eight terminals, glass membrane and night
// district. Keep the same Y-up world space for WebGL, picking and signals.

const header=`#version 300 es
precision highp float;
precision highp int;
uniform mat4 screen;
uniform mat3 basis;
uniform vec3 eye;
uniform vec2 resolution;
uniform float focal,time,memory;
const float TAU = 6.28318531;
vec3 world(vec3 p) { return p/128.; }
vec3 pigment(vec3 p) { return p/127.5; }
vec3 fog(vec3 c,float d) {
  // Stepping back must not dim the city it was done to see.
  float back=max(0.,distance(eye,vec3(-5.,14.,-98.))-60.);
  return mix(c,vec3(.034,.098,.245),smoothstep(32.+back,208.+back*1.5,d)*.78);
}
// Reflect the dominant horizon lobe without another sky or texture read.
vec3 reflectedDawn(vec3 d) {
  float east=pow(clamp(dot(d.xz,vec2(-.486,-.874)),0.,1.),12.);
  return mix(vec3(.063,.227,.397),vec3(.998,.555,.221),east)*exp2(-18.*abs(d.y+.057));
}
float salt(vec2 p) {
  vec3 a=fract(p.xyx*vec3(.1031,.103,.0973));
  a+=dot(a,a.yzx+33.33);
  return fract((a.x+a.y)*a.z);
}
`;

const skyVertex=`
out vec3 ray;
void main(){
  vec2 p=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);
  ray=basis*vec3(p,1.);
  gl_Position=vec4(p,1.,1.);
}
`;
const skyFragment=footprint+`
in vec3 ray;
out vec4 light;

// One value-noise octave per lane. Project the plume onto an oblique
// plane in direction space, independent of longitude and camera roll.
vec4 corners(vec4 h){
  h=fract(h);
  return fract(h*(h*82.147+38.167));
}
vec4 cloud(vec2 p){
  const vec4 scale=vec4(1.,2.7,7.2,17.);
  vec4 x=p.x*scale,y=p.y*scale;
  vec4 h=floor(x)*.1031+floor(y)*.34137+.42713;
  x=fract(x);x=x*x*(3.-2.*x);
  y=fract(y);y=y*y*(3.-2.*y);
  return mix(mix(corners(h),corners(h+.1031),x),
             mix(corners(h+.34137),corners(h+.44447),x),y);
}

// Two distant skylines, with tangential parallax at different radii.
// Filter the crown and side of each tower using the angular footprint.
// These lights are scenery, separate from the flight's process data.
float building(float phase){
  float a=fract(floor(phase)*.75487767);
  return fract(a*(a+17.174));
}
vec3 skyline(vec3 c,vec3 d,float angle,vec2 pixel,float east){
  float y=d.y+.143+.00073*eye.y;
  if(abs(y-.064)>.153)return c;
  float shift=d.x*eye.z-d.z*eye.x;
  float u=fract(.5+(angle+.00041*shift)/TAU)*960.;
  float h=d.y+.00041*eye.y;
  float back=clamp(.5+(.084*building(u)-.121-h)/pixel.y,0.,1.);
  // Keep half a pixel clear on each side. Even at the azimuth seam,
  // coverage falls to zero before a neighboring tower's height takes over.
  float farWidth=min(.466,.5-.5*pixel.x/.55);
  back*=clamp(1.+10.69*h,0.,1.)*clamp(.5+(farWidth-abs(fract(u)-.5))*.55/pixel.x,0.,1.);
  c=mix(c,mix(vec3(.018,.075,.21),vec3(.419,.182,.115),east),back);

  u=fract(.5+(angle+.00073*shift)/TAU)*528.-264.;
  float seed=building(u),panel=fract(seed*13.47),x=fract(u)-.5;
  vec2 width=min(vec2(.29,.113)+.209*panel,.5-.5*pixel.x);
  vec2 side=clamp(.5+(width-abs(x))/pixel.x,0.,1.);
  float gap=.038+.099*pow(seed,4.)-y;
  vec2 top=clamp(.5+(gap-vec2(.014,0.))/pixel.y,0.,1.);
  float cover=.85*max(side.x*top.x,side.y*top.y)*clamp(10.69*y,0.,1.);
  float pitch=(panel+.67)*929.;
  float litRow=.5+.5*cos(y*pitch)*clamp(3.-pixel.y*pitch,0.,1.);
  float lamp=(.083+panel*litRow*litRow)*(.22+.831*clamp(.5+(x+.082)/pixel.x,0.,1.));
  vec3 colors=mix(vec3(.107,.359,.525),vec3(.643,.249,.118),east);
  c=mix(c,vec3(.021,.05,.129)+colors*lamp,cover);
  float crown=max(0.,1.-abs(gap)/max(.00166,pixel.y))*side.y;
  return c+vec3(.996,.731,.272)*(crown*seed*(1.-.831*panel));
}

vec3 beacons(vec2 p,float pixel){
  vec3 a=fract(floor(p).xyx*vec3(.1031,.103,.0973));
  a+=dot(a,a.yzx+33.33);
  vec3 seed=fract((a.xxy+a.yzz)*a.zyx);
  vec2 q=fract(p)-(.2+.6*seed.xy);
  float r2=dot(q,q);
  // Widen the core and glint together, reducing their peak as the
  // angular footprint grows. Keep the lobes inside the source cell.
  float focus=1./(.0011+.34*pixel*pixel);
  float spike=exp2(-focus*(6.3*min(q.x*q.x,q.y*q.y)+.043*r2));
  float gain=pow(seed.z,4.);
  float intensity=(exp2(-focus*r2)+.475*spike*gain*gain)*(.0011*focus*gain)*max(0.,1.-25.*r2);
  return mix(vec3(.54,.71,.86),vec3(.93,.683,.401),pow(seed.x,4.))*intensity;
}

void main(){
  vec3 d=normalize(ray);
  vec3 sun=vec3(-5.,14.,-98.)-eye;
  float nearness=clamp(dot(d,sun)*inversesqrt(max(dot(sun,sun),.0001)),0.,1.);
  vec3 c=mix(vec3(.012,.016,.081),vec3(.017,.082,.188),.37+.32*d.y+.18*nearness);
  c+=vec3(.014,.05,.111)*pow(nearness,11.);
  float oblique=dot(d,vec3(.747,.62,-.24))+.045;
  vec4 field=cloud(vec2(dot(d,vec3(7.8,-6.5,2.61)),oblique*11.5));
  float density=dot(field,vec4(.46,.32,.14,.08));
  float v=oblique+.302*(density-.5);
  float plume=(exp2(-63.*v*v)+.251*exp2(-374.*v*v))*clamp(1.81*density-.31,0.,1.);
  float hue=max(0.,min(1.,.492+.8*density)-field.x);
  c+=mix(vec3(.019,.302,.346),vec3(.272,.073,.392),hue)*plume;

  float east=pow(clamp(dot(d.xz,vec2(-.486,-.874)),0.,1.),12.);
  float h=d.y+.057;
  float scatter=exp2(-37.*h*h)*(.53+.956*density),rim=exp2(-41.*abs(h));
  c+=mix(vec3(.016,.094,.158),vec3(.249,.092,.067),east)*scatter;
  c+=mix(vec3(.024,.119,.172),vec3(.504,.292,.101),east)*rim;
  c+=vec3(.201,.104,.066)*pow(east,8.)*rim;

  // Differentiate the direction, not the wrapped azimuth. The analytic
  // longitude derivative is continuous even across the atan seam.
  vec2 dx=dFdx(d.xz),dy=dFdy(d.xz);
  float angle=atan(d.z,d.x==0. ? .000001:d.x);
  float rate=(abs(d.x*dx.y-d.z*dx.x)+abs(d.x*dy.y-d.z*dy.x))/max(.00001,dot(d.xz,d.xz));
  float rise=fwidth(d.y);
  vec2 plane=vec2(angle/TAU,d.y)*vec2(740.,14.);
  float star=salt(floor(plane));
  // At .83 cells per pixel the padded strand plus width still fits one cell.
  float line=stripe(plane.x,.062,rate*740./TAU)*(1.-smoothstep(.31,.83,rate*740./TAU));
  float tail=smoothstep(.0,.48,fract(plane.y))*smoothstep(.0,.22,1.-fract(plane.y));
  c+=vec3(.05,.206,.316)*line*tail*pow(star,6.);
  c+=(1.-d.y*d.y)*beacons(vec2(angle*288./TAU,d.y*46.),max(rate,rise)*288./TAU);
  c=skyline(c,d,angle,max(vec2(.002,.00001),vec2(rate*528./TAU,rise)),east);
  vec3 high=max(c-.742,vec3(0.));
  light=vec4(min(c,vec3(.742))+.258*high/(high+.258),1.);
}
`;

const surfaceVertex=`
layout(location=0) in vec3 point;
layout(location=1) in vec2 tex;
layout(location=2) in vec4 paint;
layout(location=3) in vec3 axis;
layout(location=4) in float opacity;
out vec3 base,n,p;
out vec2 uv;
out float alpha;
flat out int kind;
void main(){
  p=world(point);
  base=pigment(paint.rgb);
  n=axis/127.;
  uv=tex/255.;
  alpha=opacity/255.;
  kind=int(paint.w);
  gl_Position=screen*vec4(p,1.);
}
`;
const surfaceFragment=footprint+illumination+`
// Five-petal stamp on the paper lantern. Evaluate cos(5*theta) as
// a polynomial so the centre and the angle wrap remain well-defined.
// At distance the pigment converges to its area over the printed cell.
float blossom(vec2 uv,vec2 rate) {
  vec2 point=vec2(fract(4.*uv.x)-.5,(uv.y-.5)*1.79);
  float radius=length(point);
  float x=point.x/max(radius,.00001);
  float x2=x*x;
  float petal=x*((16.*x2-20.)*x2+5.);
  float r=.155+.105*petal;
  float pixels=max(.025,length(rate*vec2(4.,1.79)));
  float slope=.525/max(.12,radius);
  float f=pixels*sqrt(1.+slope*slope*max(0.,1.-petal*petal));
  return mix(.05184,coverage(r-radius,f),1.-smoothstep(.13,.44,pixels));
}
in vec3 base,n,p;
in vec2 uv;
in float alpha;
flat in int kind;
out vec4 result;
void main(){
  vec3 dir=eye-p;
  float d=length(dir);
  vec3 normal=n/max(length(n),.001);
  vec3 col=base;
  float dry=1.;
  float rim=pow(1.-clamp(abs(dot(normal,dir/max(d,.001))),0.,1.),2.5);
  vec2 uvRate=fwidth(uv);
  if(kind==20 || (kind==8 && alpha>.22)){
    vec2 tile=uv*vec2(88.,38.);
    float edge=lattice(tile,.42);
    float dust=salt(floor(tile*2.));
    float noise=mix(1./17.,pow(dust,16.),visibleDetail(length(fwidth(tile*2.))));
    float net=lattice(uv*vec2(31.,19.),.67);
    float power=.058+.264*rim+.047*net+.127*edge+.096*noise;
    col=vec3(.072,.357,.815)+vec3(.243,.444,.006)*(rim+edge*.39+noise);
    vec2 turns=TAU*vec2(3.,2.);
    float phase=dot(uv,turns)-.5*TAU*time;
    float trace=pow(max(0.,cos(phase)),8.)*max(0.,1.-dot(uvRate,turns));
    col+=vec3(.029,.297,.186)*trace;
    dry=power*(kind==8?.73:1.);
    if(kind==20){
      vec3 v=dir/max(d,.001);
      float strength=(.076+.259*rim)*clamp(7.*dot(normal,v),0.,1.);
      col+=reflectedDawn(reflect(-v,normal))*strength/dry;
    }
  } else if(kind==21||kind==22||kind==8) {
    col*=.74+.82*lattice(uv*vec2(77.,3.),.54);
    dry=kind==8?max(.047,alpha*.66):.29;
  } else if(kind==13){
    vec2 st=uv*vec2(19.,6.);
    float paper=.75+.33*mix(.5,salt(floor(st)),visibleDetail(length(fwidth(st))))+.18*uv.y;
    float bar=clamp(.73*lattice(st,.88)+.81*lattice(uv*vec2(5.,2.),1.23),0.,1.);
    col=mix(col*vec3(1.06,.94,.8)*paper,vec3(.27,.077,.024),bar);
  } else if(kind==14){
    float stamp=blossom(uv,uvRate);
    col=mix(vec3(1.4,1.,.66),vec3(.88,.14,.047),stamp);
    col*=1.-.23*lattice(uv*vec2(20.,24.),.63);
  } else if(kind==15){
    float tile=.64+.27*cos(uv.x*54.*TAU)*visibleDetail(fwidth(uv.x*54.));
    col=col*1.42+vec3(.19,.24,.28)*pow(tile,4.);
    col*=1.-lattice(uv*vec2(54.,7.),.65)*.52;
  } else if(kind!=11) {
    col*=.79+.27*abs(dot(normal,normalize(vec3(.34,.94,.37))));
    col+=vec3(.03,.055,.097)*rim;
  }
  // Materials arrive display-encoded. Keep emissive glass independent
  // of the diffuse light field, and expose the lacquer and the paper.
  if(kind==13||kind==14||kind==11) {
    vec3 lamp=col*col;
    vec3 reflected=physical(lamp*.43,.13,.45,p,normal,false);
    col=developed(lamp*.92+reflected*.57);
  } else if(kind!=20&&kind!=21&&kind!=22&&kind!=8) {
    float foil=smoothstep(.54,.84,col.r)*smoothstep(.035,.29,col.r-col.b);
    float rough=mix(kind==15?.57:.52,.27,foil);
    vec3 light=physical(col*col,.83*foil,rough,p,normal,false);
    col=developed(light+col*col*(.32+.58*foil));
  }
  result=vec4(fog(col,d),dry);
}
`;

const solidFragment=illumination+`
in vec3 facePoint;
flat in vec3 faceNormal,paintColor;
flat in int material;
in vec3 panel;
flat in vec3 grid;
in vec4 toLight;
flat in vec4 rail;
out vec4 result;

// An analytic reflection of the real shoji. Intersect the reflected
// eye ray with the light plane, then widen its edge and mullion filter
// with ray length. An oblique view stretches the highlight naturally.
vec3 gilt(vec3 color,vec3 viewer,vec3 n,vec2 uv,vec2 pixel,vec2 extent,vec4 light,vec4 rail) {
  vec3 ray=reflect(-viewer,n);
  vec2 normal=vec2(rail.y,-rail.x);
  float facing=dot(ray.xz,normal);
  float travel=dot(light.xz,normal)/max(.01,facing);
  vec3 q=ray*travel-light.xyz;
  vec2 halfSize=vec2(light.w,rail.z);
  vec2 hit=vec2(dot(q.xz,rail.xy),q.y);
  float blur=.06+.046*abs(travel)+max(pixel.x*extent.x,pixel.y*extent.y);
  vec2 fade=clamp(.5+.5*(halfSize-abs(hit))/blur,0.,1.);
  vec2 pane=halfSize/vec2(5.,2.);
  vec2 cell=abs(fract((hit+halfSize)*.5/pane)-.5);
  vec2 glow=clamp((.5-cell)*pane/(blur+.05),0.,1.);
  float lightHit=fade.x*fade.y*clamp(8.*facing,0.,1.)*clamp(10.*travel,0.,1.);
  float energy=lightHit*(.24+.76*glow.x*glow.y)*rail.w;
  // Interlocking circles (shippo). Differentiate the face, never its
  // repeating pattern. Let thin cuts merge back into the gold at range.
  vec2 size=extent*3.25;
  vec2 p=abs(fract((uv-.5)*size)-.5);
  float cut=min(abs(length(p)-.5),abs(length(.5-p)-.5));
  float aa=max(.004,max(size.x*pixel.x,size.y*pixel.y));
  float groove=clamp(.5+(.016-cut)/aa,0.,1.)*min(1.,.032/aa);
  vec2 edge=min(uv,1.-uv)*extent;
  float frame=clamp((min(edge.x,edge.y)-.024)*160.,0.,1.);
  float relief=groove*max(0.,1.-4.*aa)*frame;
  float incidence=clamp(dot(viewer,n),0.,1.);
  vec3 body=color*vec3(.91,.56,.41)*(1.-.26*relief);
  vec3 reflected=vec3(.94,.73,.42)*energy*(1.-.53*relief);
  return body*(1.-.16*incidence)+reflected+vec3(.12,.114,.063)*(1.-frame);
}

void main(){
  float dist=distance(eye,facePoint);
  vec3 base=paintColor*paintColor;
  // Work in screen pixels. Differentiate unwrapped local UV before
  // selecting a material or repeating the cells on the building.
  vec2 uv=panel.xy;
  vec2 pixel=max(vec2(.00001),fwidth(uv));
  vec2 inset=min(uv,1.-uv)/pixel;
  float bevel=clamp(1.-.75*min(inset.x,inset.y),0.,1.)*max(0.,1.-max(pixel.x,pixel.y));
  vec3 c;
  if(material==11){
    // Folded leaves transmit the lights around them.
    c=paintColor*(.84+.18*abs(faceNormal.y));
  } else if(material==1||material==12) {
    // Lit rooms on the actual facade, stable when the eye moves. At a
    // distance the signal merges into the face rather than aliasing.
    vec2 st=uv*grid.xy, width=pixel*grid.xy;
    float seed=grid.z;
    float hashed=fract(dot(floor(st),vec2(.75487767,.56984029))+seed);
    hashed=fract(hashed*(hashed+17.174));
    vec2 room=clamp((vec2(.314,.204)-abs(fract(st)-.5))/width+.5,0.,1.);
    float light=room.x*room.y*step(.411,hashed)*hashed;
    float band=.5+.452*sin(time*1.50796+seed*TAU);
    float scan=max(0.,1.-abs(panel.z-band)/.071);
    float detail=clamp(2.*(1.-max(width.x,width.y)),0.,1.);
    float key=max(0.,dot(faceNormal,vec3(-.3998657,.7240811,.5619734)));
    vec3 v=unitVector(eye-facePoint);
    float grazing=1.-clamp(abs(dot(faceNormal,v)),0.,1.);
    grazing*=grazing;
    float emit=.147+.162*panel.z+.095*key+.263*detail*scan*scan;
    c=paintColor*emit+vec3(.009,.017,.054);
    c+=grazing*vec3(.046,.112,.191)+bevel*vec3(.128,.243,.32);
    vec3 tint=mix(vec3(.188,.592,.789),paintColor,.55);
    tint=mix(tint,vec3(.939,.508,.173),step(.867,hashed));
    c+=tint*(.612*light*detail*(1.-faceNormal.y*faceNormal.y));
    c+=reflectedDawn(reflect(-v,faceNormal))*(.117+.289*grazing);
  } else {
    float metal=material==5?1.:smoothstep(.61,.97,paintColor.r)*smoothstep(.23,.63,paintColor.g);
    float r=mix(.54,.27,metal);
    vec3 lit=physical(base,metal*.87,r,facePoint,faceNormal,false);
    bevel*=1.-smoothstep(22.,55.,dist);
    vec3 sky=vec3(.089,.17,.31);
    vec3 shaded=lit+base*(.29+.56*metal)+(.29*base+.17*sky)*bevel;
    if(rail.w>0.&&faceNormal.y>.98)
      shaded=gilt(shaded,unitVector(eye-facePoint),faceNormal,uv,pixel,grid.xy,toLight,rail);
    c=developed(shaded);
  }
  result=vec4(fog(c,dist),1.);
}
`;
const brickVertex=`
layout(location=0) in vec3 center;
layout(location=1) in vec3 extent;
layout(location=2) in vec4 paint;
layout(location=3) in vec4 q;
layout(location=4) in vec4 rectangle;
layout(location=5) in vec4 lightPlane;
out vec4 toLight;
flat out vec4 rail;
out vec3 facePoint;
flat out vec3 faceNormal,paintColor;
flat out int material;
out vec3 panel;
flat out vec3 grid;
vec3 rotatePoint(vec3 v) {
  vec4 r=q/32767.;
  return v+2.*cross(r.xyz,cross(r.xyz,v)+r.w*v);
}
void main(){
  int face=gl_VertexID/6;
  int k=int[6](0,1,2,2,1,3)[gl_VertexID%6];
  vec3 n=vec3(0.);
  n[face/2]=(face%2==0?-1.:1.);
  vec3 x=n;
  x[(face/2+1)%3]=float(k&1)*2.-1.;
  x[(face/2+2)%3]=float(k>>1)*2.-1.;
  vec3 p=world(center);
  vec3 base=pigment(paint.rgb);
  if(paint.a==11.) {
    int i=gl_VertexID/3+gl_VertexID%3;
    float a=TAU*float(i)/12.;
    float r=i==6?.031:(i%2==0?.53:.114)*(.66+.34*cos(a));
    x=gl_VertexID%3==2?vec3(0.,.32,0.):vec3(cos(a)*r,.02,sin(a)*r)*2.;
    n=vec3(0.,1.,0.);
  }
  facePoint=p+rotatePoint(x*extent/1024.);
  faceNormal=normalize(rotatePoint(n));
  paintColor=base;
  material=int(paint.w);
  panel=vec3(float(k&1),float(k>>1),.5+.5*x.y);
  vec2 lengths=vec2(extent[(face/2+1)%3],extent[(face/2+2)%3]);
  grid.xy=max(vec2(2.,3.),floor(lengths*vec2(.0078125,.01171875)));
  toLight=rectangle/128.-vec4(facePoint,0.);
  rail=lightPlane/vec4(32767.,32767.,128.,127.5);
  if(rail.w>0.)grid.xy=lengths/512.;
  grid.z=fract(dot(center,vec3(.75487767,.56984029,.123457))*.015625);
  gl_Position=screen*vec4(facePoint,1.);
}
`;

const lineVertex=strandVertex+`
layout(location=0) in vec3 from;
layout(location=1) in vec3 to;
layout(location=2) in vec4 paint;
layout(location=3) in float size;
vec4 tint(float depth,float w){
  float strength=size==0.?.22:.31+.36*smoothstep(.12,1.62,w);
  if(paint.w==4.)strength*=.57;
  if(paint.w==11.)strength*=1.22;
  return vec4(pigment(paint.rgb),strength*(1.-smoothstep(46.,238.,depth)*.79));
}
void main(){
  vec4 a=screen*vec4(world(from),1.);
  vec4 b=screen*vec4(world(to),1.);
  vec2 w=size/2048.*focal/max(vec2(.055),vec2(a.w,b.w));
  strand(a,b,clamp(w,.91,15.),tint(a.w,w.x),tint(b.w,w.y));
}
`;

const pointVertex=`
layout(location=0) in vec3 point;
layout(location=1) in float radius;
layout(location=2) in vec4 paint;
out float diameter;
out vec4 color;
void main(){
  gl_Position=screen*vec4(world(point),1.);
  gl_Position.z-=.024;
  diameter=clamp(radius/1024.*focal*3.1/max(.25,gl_Position.w),2.,138.);
  gl_PointSize=diameter;
  color=vec4(pigment(paint.rgb),mix(1.,.28,smoothstep(22.,119.,gl_Position.w)));
}
`;
const dotFragment=`
in float diameter;
in vec4 color;
out vec4 result;
void main(){
  vec2 q=gl_PointCoord*2.-1.;
  float r2=dot(q,q);
  // Integrate the two Gaussian lobes over a one-pixel footprint.
  vec2 attenuation=1./(1.+vec2(5.,51.)*(2./3.)/(diameter*diameter));
  vec2 glow=attenuation*exp(-vec2(5.,51.)*attenuation*r2);
  // Keep the point core visible behind the glass without saturating
  // the interior where thousands of additive halos overlap.
  float brightness=dot(vec2(.359,.841),glow);
  result=vec4(color.rgb,brightness*color.a);
}
`;

// Runs of the native geometry, to leave out the ones behind the eye.
function outline(mesh) {
  const {opaque}=mesh;
  return {
    surface:clusters(opaque.indices.length,3072,{bytes:opaque.vertices,stride:16,ids:opaque.indices},.2),
    boxes:clusters(mesh.boxes.length/24,512,{bytes:mesh.boxes,stride:24,
      // Leaves (material 11) reach twice their extent.
      sizes:[6,2/1024]},.2),
    lines:clusters(mesh.lines.length/20,768,{bytes:mesh.lines,stride:20,corners:[0,6]},.2)
  };
}

export function makeNightRenderer(device) {
  const {gl}=device;
  const program=device.programs(header);
  const batches=new Map();
  let light;
  const byte=gl.UNSIGNED_BYTE,short=gl.SHORT,word=gl.UNSIGNED_SHORT;
  const tri=[[3,short,16,0],[2,byte,16,6],[4,byte,16,8],[3,gl.BYTE,16,12],[1,byte,16,15]];
  function upload(mesh) {
    if (batches.has(mesh)) return batches.get(mesh);
    // Both are drawn without regard to order: solids, and light that adds up.
    const near={...mesh,boxes:gather(mesh.boxes,24),lines:gather(mesh.lines,20)};
    const batch={
      surface:program(surfaceVertex,surfaceFragment,tri,mesh.opaque.vertices,mesh.opaque.indices),
      glass:program(surfaceVertex,surfaceFragment,tri,mesh.glass.vertices,mesh.glass.indices),
      boxes:program(brickVertex,solidFragment,[[3,short,0],[3,word,6],[4,byte,12],[4,short,16],
        [4,short,24],[4,short,32]].map(([n,type,offset])=>[n,type,BOX_STRIDE,offset,1]),nightBoxes(near)),
      threads:program(lineVertex,strandFragment,[[3,short,20,0,1],[3,short,20,6,1],
        [4,byte,20,12,1],[1,word,20,16,1]],near.lines),
      points:program(pointVertex,dotFragment,[[3,short,12,0],[1,word,12,6],[4,byte,12,8]],mesh.dots),
      mesh,runs:outline(near)
    };
    batches.set(mesh,batch);
    return batch;
  }
  const sky=program(skyVertex,skyFragment);
  let traffic,expanse;
  return (cam,worlds,foreground,time)=>{
    light??=device.lightMap(worlds[0].field);
    light();
    const layers=worlds.map(upload);
    const seen=frustum(cam);
    device.begin();
    for (const layer of layers) {
      layer.surface(cam);
      visible(layer.runs.surface,seen,(first,n)=>gl.drawElements(gl.TRIANGLES,n,gl.UNSIGNED_INT,4*first));
      layer.boxes(cam,time);
      visible(layer.runs.boxes,seen,(first,n)=>{
        layer.boxes.part(first);
        gl.drawArraysInstanced(gl.TRIANGLES,0,36,n);
      });
    }
    const [x,y,z,radius]=worlds[0].network.center;
    expanse??=outerWorld(device,{anchor:[x,0,z],hub:[x,y,z,radius]});
    const shut=layers.length>1;
    expanse.solid(cam,time,shut);
    device.backdrop(sky,cam);
    expanse.glow(cam,time,shut);
    device.translucent(true);
    for (const layer of layers) {
      layer.glass(cam,time);
      gl.drawElements(gl.TRIANGLES,layer.mesh.glass.indices.length,gl.UNSIGNED_INT,0);
      layer.threads(cam);
      visible(layer.runs.lines,seen,(first,n)=>{
        layer.threads.part(first);
        gl.drawArraysInstanced(gl.TRIANGLES,0,6,n);
      });
      layer.points(cam);
      gl.drawArrays(gl.POINTS,0,layer.mesh.dots.length/12);
    }
    if(foreground) {
      traffic??=transfers(device,program,worlds[0].network);
      traffic(cam,time);
    }
    device.finish(foreground,false,expanse.optics(cam));
  };
}
