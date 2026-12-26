// Illustrative traffic from the native Transfer::outside routes. These
// lights belong to the world, behind the paper. Actual counts, user input
// and labels stay on the annotation plane.
const vertex=`
layout(location=0) in vec3 start;
layout(location=1) in vec3 finish;
layout(location=2) in vec3 bend;
layout(location=3) in vec3 timing;
uniform vec4 hub;
uniform float density;
uniform int stride;
flat out vec4 head;
flat out vec4 trail;
vec4 route(float u){
  return screen*vec4(mix(start,finish,u)+bend*sin(u*3.14159265),1.);
}
vec2 pixel(vec4 p){return .5*resolution*(1.+p.xy/max(p.w,.001));}
void main(){
  int id=gl_InstanceID;
  int i=int[6](0,1,2,2,1,3)[gl_VertexID];
  vec2 corner=vec2(i&1,i>>1);
  vec4 origin;
  vec2 lo,hi;
  gl_Position=vec4(2.,2.,2.,1.);
  head=trail=vec4(0.);
  if(id==1) {
    origin=screen*vec4(hub.xyz,1.);
    float r=1.8*focal*hub.w/max(origin.w,.001);
    if(origin.w<.2||r>1.8*max(resolution.x,resolution.y))return;
    head=vec4(pixel(origin),r,-1.);
    lo=head.xy-r;
    hi=head.xy+r;
  } else {
    if(id%stride!=0)return;
    float u=1.-(1.-fract((time-timing.x)/timing.y))*timing.y/timing.z;
    if(u<0.)return;
    origin=route(u);
    if(origin.w<.2)return;
    vec4 a=route(max(u-.04,0.)),b=route(min(u+.04,1.));
    float size=clamp(.067*focal/origin.w,.87*density,3.2*density);
    head=vec4(pixel(origin),size,id%5==0?1.:0.);
    vec2 p=pixel(a),q=pixel(b);
    if(min(a.w,b.w)<.2||length(p-q)>.26*resolution.x)p=q=head.xy;
    trail=vec4(p,q);
    lo=min(head.xy-6.2*size,min(p,q)-size-1.);
    hi=max(head.xy+6.2*size,max(p,q)+size+1.);
  }
  gl_Position=vec4((2.*mix(lo,hi,corner)/resolution-1.)*origin.w,origin.zw);
}
`;
const fragment=`
flat in vec4 head;
flat in vec4 trail;
out vec4 result;
float stroke(vec2 p,vec2 a,vec2 b,float width){
  vec2 d=b-a;
  float t=clamp(dot(p-a,d)/max(.0001,dot(d,d)),0.,1.);
  return clamp(.5+.5*width-length((p-a)-t*d),0.,min(1.,width));
}
void main(){
  vec2 xy=gl_FragCoord.xy;
  float d=length(xy-head.xy),r=head.z;
  if(head.w<0.){
    result=vec4(vec3(.082,.49,.89),.19*pow(max(0.,1.-d/r),1.8));
    return;
  }
  vec3 hue=mix(vec3(1.,.283,.021),vec3(.205,1.,.996),head.w);
  float flame=exp(-.18*d*d/(r*r));
  float path=.34*stroke(xy,trail.xy,trail.zw,.76*r)+.21*stroke(xy,trail.xy,head.xy,1.91*r);
  vec3 c=hue*(.83*flame+path)+vec3(1.,.937,.681)*clamp(.5+.96*r-d,0.,1.);
  result=vec4(c,1.);
}
`;

export function transfers(device,program,network) {
  const {gl}=device;
  const routes=network.transfers;
  const data=new Float32Array(12*routes.length);
  routes.forEach((v,i)=>data.set(v,i*12));
  // The odd slots are unused in both density modes. Reserve #1 for the
  // hub's distant corona so all lights share a single instanced draw.
  const bind=program(vertex,fragment,[0,12,24,36].map(offset=>[3,gl.FLOAT,48,offset,1]),data);
  return (cam,time)=>{
    const u=bind(cam,time);
    gl.uniform4fv(u.hub,network.center);
    gl.uniform1f(u.density,gl.drawingBufferHeight/cam.height);
    gl.uniform1i(u.stride,cam.width<590||cam.height<412?4:2);
    gl.drawArraysInstanced(gl.TRIANGLES,0,6,routes.length);
  };
}
