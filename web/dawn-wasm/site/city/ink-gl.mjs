import { refineRibbons } from '../spatial/ribbons.mjs';
import { outerWorld } from '../spatial/expanse.mjs';
import { clusters, frustum, gather, lengths, visible } from '../spatial/cull.mjs';
import { illumination } from '../spatial/lighting.mjs';
// Render the native Weave.cpp mesh. Shader coordinates and pigments use the
// Metal edition's Field, Brush, Inkwork and Streams materials. Kernel.glsl is
// generated directly from the same source as the native glass membrane.
import { footprint, strandVertex, strandFragment } from '../spatial/filter.mjs';
import { kernelField } from './ink-source.mjs';

const header = `#version 300 es
precision highp float;
precision highp int;
uniform mat4 screen;
uniform vec3 eye;
uniform float time;
uniform float memory;
uniform float focal;
uniform vec2 resolution;
const vec3 core = vec3(5.,15.37,-31.);
const float TAU = 6.28318530718;
float hash(vec2 p){
  vec3 q=fract(p.xyx*vec3(.1031,.103,.0973));
  q+=dot(q,q.yzx+33.33);
  return fract((q.x+q.y)*q.z);
}
float noise2(vec2 p){
  vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);
  return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);
}
vec3 position(vec3 q) { return q*(1./128.)-vec3(0.,0.,88.); }
vec3 palette(vec3 color) {
  float gray=dot(color,vec3(.3,.59,.11));
  return mix(color,vec3(gray)*vec3(1.,.975,.946),memory*.81);
}
vec3 haze(vec3 color, float d){
  // Stepping back must not wash out the calligraphy it was done to see.
  float back=max(0.,distance(eye,core)-100.);
  float fog=.77*smoothstep(50.+back,324.+back*1.5,d);
  return palette(mix(color,vec3(1.,.912,.815),fog));
}
`;

const skyVertex = `
out vec3 ray;
uniform mat3 basis;
void main(){
  vec2 p=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);
  gl_Position=vec4(p,1.,1.);
  ray=basis*vec3(p,1.);
}
`;

const skyFragment = `
in vec3 ray;
out vec4 result;
void main(){
  vec3 d=normalize(ray);
  float sunlight=pow(max(0.,dot(d,normalize(vec3(.75,.41,-1.02)))),7.);
  vec3 peach=mix(vec3(.969,.691,.433),vec3(.959,.806,.682),smoothstep(0.,.49,d.y));
  peach+=vec3(.242,.209,.178)*sunlight;
  vec3 mist=mix(vec3(.413,.393,.481),vec3(1.004,.824,.689),smoothstep(-.55,.13,d.y));
  vec3 sky=mix(mist,peach,smoothstep(-.013,.23,d.y));
  sky+=vec3(.079,.102,.156)*exp(-17.*abs(d.y-.06));
  // Two cloud banks at different altitudes keep parallax on mobile.
  float back=max(0.,distance(eye,core)-100.);
  for(int j=0;j<2;j++){
    float dist=(max(eye.y,-12.)+48.-31.*float(j))/max(.015,-d.y);
    vec2 p=(eye.xz+d.xz*dist+vec2(.234,-.113)*time)*(.029+.016*float(j));
    float n=.46*noise2(p)+.32*noise2(p*2.7)+.14*noise2(p*7.2)+.08*noise2(p*17.);
    float cloud=smoothstep(.27,.63,n)*(1.-smoothstep(132.+back,373.+back*2.,dist));
    sky=mix(sky,mix(vec3(.52,.465,.509),vec3(1.14,1.07,.99),n+.22),cloud);
  }
  result=vec4(palette(sqrt(max(sky,vec3(0.))))+vec3((hash(gl_FragCoord.xy)-.5)*.013),1.);
}
`;

const meshVertex = kernelField + `
layout(location=0) in vec4 posKind;
layout(location=1) in vec4 texAxis;
layout(location=2) in vec2 params;
flat out int kind;
out vec3 uv;
out vec3 world;
out vec3 radial;
out float fold;
void main(){
  kind=int(posKind.w);
  vec3 p=position(posKind.xyz);
  float s=texAxis.x/((kind==23||kind==27)?16.:16384.);
  float v=texAxis.y/16384.;
  float seed=params.x/64.;
  vec3 axis=vec3(texAxis.z,0.,texAxis.w)/256.;
  uv=vec3(s,v,seed);
  radial=vec3(0.,1.,0.);
  fold=0.;
  if(kind==25){
    radial=normalize(p-core);
    vec4 empty=vec4(0.,0.,0.,-1.);
    vec4 ripple=kernelWave(radial,time,vec4(0.),empty,empty,empty,empty);
    p+=radial*ripple.x;
    fold=ripple.y;
  }else if(kind==23){
    float wave=.124*s-1.02*time+.53*sin(.044*s+.71*time)+.019*p.z;
    float twist=.054*s-.38*time+.16*sin(.847*time+.13*s);
    float wind=.273*sin(wave)+.123*cos(twist*3.3)-.037*sin(3.4*wave+twist);
    p+=axis*wind;
    p.y+=(.061+.132*sin(twist+wave)+.063*cos(2.31*wave))*length(axis);
  }else if(kind==27){
    int flags=int(params.y);
    float strand=float(flags&3), signX=(flags&4)==4?1.:-1.;
    float phi=s*(.079+.016*strand)-time*(.72+.133*strand)+seed+.471*sin(.071*s-time*.32+seed);
    float flutter=sin(.31*s-.92*time+seed);
    float crest=.41+.22*sin(.47*phi+seed)+.061*flutter;
    float lift=float(flags>>3)/255.*smoothstep(-.43,.925,cos(phi));
    float a=phi*.67+seed+.19*flutter;
    float ribbon=(.093/(1.+strand*.67))*(.73+.23*flutter)*v;
    vec3 tangent=vec3(axis.z,0.,-axis.x)*signX;
    p+=lift*(axis*(.34+.39*crest+.19*sin(a)+ribbon*cos(a))+
      vec3(0.,length(axis)*(crest+.23*cos(a)+ribbon*sin(a)),0.)+tangent*(.43*sin(phi)+ribbon*.51));
  }
  world=p;
  gl_Position=screen*vec4(p,1.);
}
`;

const meshFragment = kernelField + footprint + illumination + `
flat in int kind;
uniform int coveragePass;
in vec3 uv;
in vec3 world;
in vec3 radial;
in float fold;
out vec4 result;
// Compute both the filtered value and the variation from the original
// signal. Never differentiate a value that already depends on fwidth.
vec2 fiber(vec2 p) {
  float n=noise2(p), weight=visibleDetail(length(fwidth(p)));
  return vec2(mix(.5,n,weight),fwidth(n)*weight);
}
vec3 ink(out float opacity){
  float u=uv.x,v=uv.y,stamp=uv.z;
  float swirl=.61*sin(.186*u-1.38*time+stamp)+.33*cos(.097*u-.69*time+v*3.);
  v+=(.024*swirl+.021*sin(7.*v+.21*u-time*1.47))*(.2+.8*abs(v));
  u-=time*3.43+.86*swirl;
  vec2 tooth=fiber(vec2(u*.251,v*134.+stamp));
  vec2 edge=fiber(vec2(u*.424,v*23.+stamp));
  vec2 grain=fiber(vec2(u*1.99,v*356.));
  vec2 noise=tooth*.50+edge*.3+grain*.20;
  float n=noise.x;
  float contour=.718+.064*cos(.317*u+stamp)-abs(v);
  opacity=coverage(contour+.39*n,max(fwidth(contour),fwidth(v))+.39*noise.y);
  vec3 c=mix(vec3(.003,.0017,.0027),vec3(.085,.079,.098),n*n+.481*smoothstep(.51,.881,abs(v)));
  vec2 st=vec2(u*.313,abs(v)*5.);
  vec2 dx=dFdx(st), dy=dFdy(st);
  float leaf=0.;
  for(int k=0;k<3;k++){
    vec2 delta=fract(st+vec2(.51,.49)*float(k))-vec2(.5,.61);
    float r=length(delta);
    vec2 dir=delta/max(r,.0001);
    float dr=abs(dot(dir,dx))+abs(dot(dir,dy));
    float vein=stripe(r*7.84,.086,dr*7.84);
    leaf+=coverage(-delta.y-.031,max(.03,abs(dx.y)+abs(dy.y)))*coverage(.527-r,dr)*vein;
  }
  vec2 flake=vec2(u*2.76,v*268.);
  float grit=mix(.021,step(.979,hash(floor(flake))),visibleDetail(length(fwidth(flake))));
  float glint=.5+.5*cos(u*.296+time*.74+v*7.);
  float gilt=leaf*smoothstep(.441,.65,abs(v))+grit*(.51+.49*edge.x);
  float phase=v*21.+.49*edge.x;
  gilt+=stripe(phase,.024,21.*fwidth(v)+.49*edge.y)*.343*smoothstep(.346,.781,n)+.32*smoothstep(.743,.91,n);
  vec3 gold=mix(vec3(.388,.149,.014),vec3(2.24,1.18,.289),glint);
  return mix(c,gold,clamp(gilt,0.,1.));
}
vec3 glass(){
  vec3 n=normalize(radial), view=normalize(eye-world);
  float rim=pow(1.-clamp(abs(dot(n,view)),0.,1.),2.);
  vec2 q=uv.xy*vec2(153.,73.);
  float cell=mix(.5,hash(floor(q)),visibleDetail(length(fwidth(q)))), wire=lattice(uv.xy*vec2(28.,14.),.77);
  float detail=1.-smoothstep(.61,1.51,length(fwidth(q)));
  vec3 blue=mix(vec3(.0005,.006,.078),vec3(.002,.083,.452),.52+.46*n.y);
  vec3 color=blue*(.51+.61*cell)+vec3(.21,.71,1.97)*(rim+wire*.42+lattice(q,.68)*detail*.19);
  color+=vec3(.74,.899,1.431)*step(.957,cell)*detail;
  color+=kernelInterior(n,view,time,fold)+vec3(.011,.154,.481)*fold;
  return color;
}
void main(){
  vec3 c=vec3(.022,.016,.024);
  float opacity=1.;
  if(kind==23)c=ink(opacity);
  else if(kind==24){
    float teeth=lattice(uv.xy*vec2(116.,5.),.74), marks=lattice(uv.xy*vec2(16.,1.),.951);
    float rose=.5+.5*sin(uv.x*TAU*12.+uv.y*2.3);
    vec3 coat=mix(vec3(.017,.009,.011),vec3(.119,.061,.016),rose*.61);
    float tick=.79*rule(abs(uv.y-.5)-.423,.011)+.26*teeth+.48*marks;
    c=mix(coat,vec3(1.66,.806,.213),clamp(tick,0.,1.));
  }else if(kind==25)c=glass();
  else if(kind==26){
    float gold=lattice(uv.xy*vec2(513.,9.),.49)*.426+smoothstep(.31,.49,abs(uv.y-.5));
    c=mix(vec3(.119,.014,.01),vec3(1.27,.52,.103),gold);
  }else if(kind==27){
    vec2 grit=fiber(vec2((uv.x-5.7*time)*.61,uv.y*21.+uv.z));
    float edgeDistance=.37+.74*grit.x-abs(uv.y);
    opacity=coverage(edgeDistance,fwidth(uv.y)+.74*grit.y);
    float silk=rule(uv.y+.28+.18*sin(.361*(uv.x-5.7*time)+uv.z),.036);
    c=mix(vec3(.019,.012,.023),vec3(1.72,.786,.139),silk+smoothstep(.82,.93,grit.x));
  }
  vec3 normal=unitVector(cross(dFdx(world),dFdy(world)));
  if(opacity<=0. || (coveragePass==1 && opacity<1.) || (coveragePass==2 && opacity>=1.))discard;
  if(kind!=25){
    float metal=smoothstep(.12,.49,c.r)*smoothstep(.02,.23,c.r-c.b);
    float rough=mix(kind==23?.65:.48,.26,metal);
    vec3 lit=physical(c,.9*metal,rough,world,normal,true);
    c=mix(c,lit+c*(.12+.46*metal),.64);
    // Preserve the value contrast between absorbent soot and gold leaf.
    if(kind==23)c*=mix(.48,1.13,smoothstep(.047,.23,c.r));
  }
  result=vec4(haze(developed(c),distance(world,eye)),opacity);
}
`;

const threadVertex = strandVertex + `
layout(location=0) in vec4 from;
layout(location=1) in vec4 startColor;
layout(location=2) in vec4 to;
layout(location=3) in vec4 endColor;
// How many strokes each drawn one stands for.
uniform float gather;
vec4 thread(vec3 p,float size,vec4 paint,float depth) {
  float kind=paint.w;
  vec3 rgb=paint.xyz/127.5;
  float alpha=kind==14.?.21:kind==15.?.36:kind==0.?.55:.76;
  alpha*=clamp(.5+size*focal/(4096.*max(depth,.05)),.51,1.25);
  if(kind==13. || kind==16.)rgb*=.93+.19*cos(.21*p.z+.12*p.x-1.7*time);
  if(gather>1.)alpha=1.-pow(1.-min(alpha,.98),gather);
  return vec4(haze(rgb,depth),alpha);
}
void main(){
  vec3 p=position(from.xyz),q=position(to.xyz);
  vec4 a=screen*vec4(p,1.),b=screen*vec4(q,1.);
  strand(a,b,vec2(1.),thread(p,from.w,startColor,a.w),thread(q,to.w,endColor,b.w));
}
`;
const pointVertex = `
layout(location=0) in vec4 posSize;
layout(location=1) in vec4 paint;
out vec4 color;
out float radius;
void main(){
  vec3 p=position(posSize.xyz);
  vec3 rgb=paint.xyz/127.5;
  gl_Position=screen*vec4(p,1.);
  float scale=focal/max(.05,gl_Position.w);
  float diameter=clamp(scale*posSize.w/4096.*1.27,.6,30.);
  if(paint.w==2.)rgb*=.94+.29*cos(.71*p.z+time*1.6);
  radius=.5*diameter;
  gl_PointSize=max(diameter+2.,3.);
  color=vec4(haze(rgb,gl_Position.w),clamp(diameter,.3,1.));
}
`;
const pointFragment = `
in vec4 color;
in float radius;
out vec4 result;
void main(){
  float r=max(radius+.99,1.5)*length(gl_PointCoord*2.-1.);
  float spread=max(.32*radius,.66);
  float opacity=1.-smoothstep(.68*radius-spread,.68*radius+spread,r);
  result=vec4(color.rgb,.88*color.a*opacity);
}
`;
const solidFragment = `
in vec4 color;
out vec4 result;
void main(){result=color;}
`;
const boxVertex = `
layout(location=0) in vec4 posYaw;
layout(location=1) in vec4 extent;
layout(location=2) in vec4 paint;
out vec4 color;
const int face[6]=int[6](0,1,2,2,1,3);
void main(){
  int triangle=gl_VertexID/6,corner=face[gl_VertexID%6];
  float signZ=(triangle&1)==0?-.5:.5;
  vec3 v=vec3(float(corner&1)-.5,float(corner/2)-.5,signZ);
  v=triangle<2?v:triangle<4?v.zxy:v.yzx;
  v*=extent.xyz/4096.;
  vec2 a=vec2(cos(extent.w/2048.),sin(extent.w/2048.));
  v.yz=mat2(a.x,a.y,-a.y,a.x)*v.yz;
  a=vec2(cos(posYaw.w/2048.),sin(posYaw.w/2048.));
  v.xz=mat2(a.x,-a.y,a.y,a.x)*v.xz;
  gl_Position=screen*vec4(position(posYaw.xyz)+v,1.);
  vec3 pigment=(paint.xyz/127.5)*(.69+.055*float(triangle));
  color=vec4(haze(pigment,gl_Position.w),1.);
}
`;

export function makeRenderer(device,mesh) {
  const {gl}=device;
  const program=device.programs(header);
  const sky=program(skyVertex,skyFragment);
  const light=device.lightMap(mesh.field);
  const {surfaces,indices}=refineRibbons(mesh);
  const surface=program(meshVertex,meshFragment,
    [[4,gl.SHORT,20,0],[4,gl.SHORT,20,8],[2,gl.SHORT,20,16]],surfaces,indices);
  const marks=[[4,gl.SHORT,12,0],[4,gl.UNSIGNED_BYTE,12,8]];
  const ink=gather(mesh.lines,24,12);
  const thread=program(threadVertex,strandFragment,
    [[4,gl.SHORT,24,0,1],[4,gl.UNSIGNED_BYTE,24,8,1],
     [4,gl.SHORT,24,12,1],[4,gl.UNSIGNED_BYTE,24,20,1]],ink);
  const point=program(pointVertex,pointFragment,marks,mesh.dots);
  const boxes=program(boxVertex,solidFragment,
    [[4,gl.SHORT,20,0,1],[4,gl.SHORT,20,8,1],[4,gl.UNSIGNED_BYTE,20,16,1]],mesh.boxes);
  let expanse;
  // Runs of the calligraphy, and how closely the strokes of each one lie.
  const strokes={bytes:ink,stride:24,corners:[0,12],shift:-88}, total=mesh.lines.length/24;
  const cloth=clusters(indices.length,3072,{bytes:surfaces,stride:20,ids:indices,shift:-88},3.2);
  const solids=clusters(mesh.boxes.length/20,512,{bytes:mesh.boxes,stride:20,shift:-88,sizes:[8,1/8192]},.2);
  const runs=clusters(total,1024,strokes,.2), spans=lengths(total,1024,strokes);
  return (cam,time,recorded,foreground)=>{
    expanse??=outerWorld(device,{anchor:[5,0,-31],hub:[5,15.37,-31,6.2],day:true});
    light();
    const seen=frustum(cam), scale=cam.focal*gl.drawingBufferHeight/cam.height;
    device.begin();
    // Without samples the edges of the ribbons blend into what is behind.
    const early=device.samples<2;
    if(early) device.backdrop(sky,cam,time,recorded);
    device.cutout(pass=>{
      const u=surface(cam,time,recorded);
      gl.uniform1i(u.coveragePass,pass);
      visible(cloth,seen,(first,n)=>gl.drawElements(gl.TRIANGLES,n,gl.UNSIGNED_INT,4*first));
    },()=>{
      boxes(cam,time,recorded);
      visible(solids,seen,(first,n)=>{
        boxes.part(first);
        gl.drawArraysInstanced(gl.TRIANGLES,0,36,n);
      });
    });
    expanse.solid(cam,time,false,recorded);
    if(!early) device.backdrop(sky,cam,time,recorded);
    // A recorded view shows the city as it was; the living lights stay out.
    if(!recorded)expanse.glow(cam,time);
    device.translucent();
    const u=thread(cam,time,recorded);
    // From afar a hundred strokes fall on one pixel. Draw every second,
    // fourth or eighth, each as dense as the ones it stands for.
    visible(runs,seen,(first,n,step)=>{
      thread.part(first,step);
      gl.uniform1f(u.gather,step);
      gl.drawArraysInstanced(gl.TRIANGLES,0,6,Math.ceil(n/step));
    },(x,y,z,r,i)=>{
      const away=Math.max(1,Math.hypot(x-cam.eye[0],y-cam.eye[1],z-cam.eye[2])-r);
      const layers=spans[i]*away/(scale*1.6*r*r)/device.share;
      return layers<2.2?1:layers<4.4?2:layers<8.8?4:8;
    });
    point(cam,time,recorded);
    gl.drawArrays(gl.POINTS,0,mesh.dots.length/12);
    device.finish(foreground,true,recorded?null:expanse.optics(cam));
  };
}
