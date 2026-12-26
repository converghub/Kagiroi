// The crease is a hinge in object space. Use the same camera-relative
// matrix and flutter as the reference painter. Keep the print on the
// *unfolded* sheet, so patterns meet across the folds as the bird moves.
import { footprint } from '../spatial/filter.mjs';
import { illumination } from '../spatial/lighting.mjs';

const header=`#version 300 es
precision highp float;
precision highp int;
uniform mat3 basis;
uniform vec3 eye;
uniform bool daylight;
`;

const vertex=`
layout(location=0) in vec3 home;
layout(location=1) in vec2 face;
uniform vec2 resolution;
uniform float focal;
uniform mat4 pose;
uniform vec4 wing; // scale, flutter, bank, lift
uniform vec2 trim; // counter-roll, pitch
out vec3 paper, ray, side;
out vec4 material;
mat2 rotate(float a){return mat2(cos(a),sin(a),-sin(a),cos(a));}
void main(){
  paper=home;
  vec2 hinge=vec2(0.,.12);
  float angle=wing.y*face.y+trim.x*abs(face.y);
  vec3 folded=vec3(rotate(angle)*(home.xy-hinge)+hinge,home.z);
  folded.yz=rotate(trim.y)*folded.yz;
  vec3 view=mat3(pose)*folded*wing.x;
  view.xy=rotate(wing.z)*view.xy;
  view+=pose[3].xyz*vec3(wing.x,1.,1.);
  view.y+=wing.w;
  float depth=-view.z;
  // Differentiate the short eye-relative vector before adding the city
  // origin. Large world coordinates otherwise quantize the face normal.
  ray=normalize(basis[0])*view.x+normalize(basis[1])*view.y+basis[2]*depth;
  float thin=max(abs(face.y),clamp(.52*home.y+.08,0.,1.));
  material=vec4(face.x,abs(face.y),dot(view.xy,vec2(-1.44,4.)),thin);
  side=vec3(gl_VertexID%3==0,gl_VertexID%3==1,gl_VertexID%3==2);
  gl_Position=vec4(view.xy*2.*focal/resolution,1.02*depth-1.01,depth);
}
`;

const fragment=footprint+illumination+`
in vec3 paper, ray, side;
in vec4 material;
out vec4 result;
float fleck(vec2 p){
  vec3 h=fract(p.xyx*vec3(.1031,.103,.0973));
  h+=dot(h,h.yzx+33.33);
  return fract((h.x+h.y)*h.z);
}
vec2 turn(vec2 p,float a){
  return mat2(cos(a),sin(a),-sin(a),cos(a))*p;
}
// Nested seigaiha brush lines. Differentiate before folding into a
// repeating tile. Narrow rings converge to their average at a distance.
float waves(vec2 p) {
  vec2 dx=dFdx(p),dy=dFdy(p);
  float pattern=0.;
  for(int i=0;i<3;i++) {
    float layer=floor(p.y*3.)-float(i);
    vec2 q=vec2(fract(p.x+.5*layer)-.5,p.y-layer/3.);
    float r=length(q);
    vec2 n=q/max(.00001,r);
    float pixel=abs(dot(n,dx))+abs(dot(n,dy));
    float arc=stripe(r*11.,.135,11.*pixel);
    pattern+=coverage(.5-r,pixel)*arc;
  }
  return min(1.,pattern);
}
vec2 bloom(vec2 p) {
  vec2 q=fract(p)-.5;
  float r=length(q), size=.136+.219*fleck(floor(p));
  float pixel=max(length(fwidth(p)),.00001);
  float petal=.72+.233*cos(5.*atan(q.y,q.x+.00001)+.7);
  float flower=coverage(petal*size-r,pixel);
  float heart=coverage(.016-abs(r-.048),pixel);
  return mix(vec2(.108,.015),vec2(flower,heart),visibleDetail(4.*pixel));
}
void main(){
  vec3 n=unitVector(cross(dFdx(ray),dFdy(ray)));
  vec3 view=unitVector(-ray);
  vec3 edge=side/max(fwidth(side),vec3(.00004));
  float inset=min(edge.x,min(edge.y,edge.z));
  float rim=1.-smoothstep(.08,2.08,inset);
  float span=clamp(abs(paper.x)/2.576,0.,1.);
  float shadow=(1.-.61*exp2(-2.2*abs(paper.x))*material.y)*(1.-.392*exp2(-.211*inset));
  // The projection onto (x, z + y/4) avoids an almost edge-on print
  // on the rear folds while keeping duplicate corners exactly aligned.
  vec2 uv=vec2(paper.x,paper.z+.25*paper.y);
  float arcs=waves(turn(uv,.173)*vec2(2.38,2.71));
  vec2 flower=bloom(turn(uv,.39)*2.18+vec2(.17,.29));
  vec2 st=turn(uv,-.49)*5.42;
  float circuit=stripe(st.x+.47*sin(st.y*.6),.035,fwidth(st.x)+.29*fwidth(st.y));
  circuit+=stripe(st.y*.25,.056,.25*fwidth(st.y))*.55;
  float glint=pow(.5+.5*cos(7.*uv.x+uv.y*2.3+material.z),16.);
  vec2 fiber=uv*vec2(91.,46.);
  float detail=visibleDetail(length(fwidth(fiber)));
  float flecks=fleck(floor(fiber));
  float grain=mix(.5,flecks,detail);
  float sparkle=clamp(11.*flecks-10.,0.,1.)*detail;
  float v=clamp(material.x*(.93+.075*paper.y),0.,1.);
  float density=.42+.58*material.y;
  float foil=clamp((arcs*.85+circuit*.29)*(1.-flower.x)+flower.y,0.,1.)*density;
  vec3 dye=daylight?mix(vec3(.162,.002,.002),vec3(1.,.054,.006),v):
                    mix(vec3(.119,.004,.009),vec3(1.16,.172,.014),v*v);
  vec3 gold=vec3(1.12,.476,.054)+glint*vec3(1.23,.76,.175);
  dye=mix(dye,vec3(1.,.924,.834),flower.x*density*(daylight?.89:.8));
  dye=mix(dye,gold,foil*.81)*(.942+.117*grain);
  float rough=mix(.726,.236,foil)+.1*grain;
  vec3 light=physical(dye,foil*.87,rough,eye+ray,n,daylight);
  float grazing=pow(clamp(1.-abs(dot(view,n)),0.,1.),3.);
  vec3 sheen=(.05+.25*glint)*vec3(.99,.57,.22)*grazing;
  // Layered paper darkens at the root. The outer sheet catches the light
  // from behind, including the narrow return beside each raised crease.
  vec3 key=normalize(basis[0])*.32+normalize(basis[1])*.85+basis[2]*.43;
  float thin=span*span*(.46+.54*abs(dot(n,key)))+.46*exp2(-.064*inset);
  thin*=material.w*(daylight?.16:1.)*(.27+.73*v)*(1.-.68*flower.x*density);
  vec3 c=(light*(daylight?.59:.86)+dye*((daylight?.42:.81)-.15*foil))*shadow+sheen;
  c+=vec3(1.194,.728,.188)*thin+vec3(.887,.761,.304)*sparkle*(.46+.62*glint);
  vec3 crease=vec3(1.58,.922,.452)+glint*vec3(1.08,.81,.317);
  result=vec4(developed(mix(c,crease,rim*.86*(.44+.51*v))),1.);
}
`;

// A WebGL context can be rebuilt while the same flight remains active.
const programs=new WeakMap();
export function paintPaper(device,cam,folds,matrix,day,k,{flutter,roll,lift,counter,pitch}) {
  const {gl}=device;
  let use=programs.get(device);
  if(!use) {
    use=device.programs(header)(vertex,fragment,[[3,gl.FLOAT,20,0],[2,gl.FLOAT,20,12]],folds);
    programs.set(device,use);
  }
  const u=use(cam);
  gl.uniform1i(u.daylight,day?1:0);
  gl.uniformMatrix4fv(u.pose,false,matrix);
  gl.uniform4f(u.wing,k,flutter,roll,lift);
  gl.uniform2f(u.trim,counter,pitch);
  gl.drawArrays(gl.TRIANGLES,0,folds.length/5);
}
