// Shader utilities shared between the night glass and the calligraphic
// districts. Differentiate the continuous phase before wrapping or clipping.
export const footprint = `
float coverage(float distanceInside,float pixel) {
  float r=max(.00001,.64*pixel);
  return smoothstep(-r,r,distanceInside);
}
float visibleDetail(float rate) { return 1.-smoothstep(.31,1.18,rate); }
float stripeArea(float x,float width) {
  return floor(x)*width+clamp(fract(x)-.5+.5*width,0.,width);
}
// Area of a repeating stroke in this pixel. At distance its integrated
// energy tends to the duty cycle instead of flashing on and off.
float stripe(float phase,float width,float pixel) {
  float x=fract(phase), range=clamp(pixel*1.12,.0002,1.);
  return clamp((stripeArea(x+.5*range,width)-stripeArea(x-.5*range,width))/range,0.,1.);
}
float rule(float x,float width) {
  float range=max(.0001,fwidth(x)*1.12);
  return clamp((.5*(width+range)-abs(x))/range,0.,min(1.,width/range));
}
float lattice(vec2 st,float halfWidth) {
  vec2 rate=max(fwidth(st),vec2(.0001));
  vec2 w=clamp(2.*halfWidth*rate,vec2(.0),vec2(.48));
  vec2 s=vec2(stripe(st.x+.5,w.x,rate.x),stripe(st.y+.5,w.y,rate.y));
  s*=1.-smoothstep(.43,1.16,rate);
  return max(s.x,s.y);
}
`;

// Convert a pair of endpoints to a padded, depth-tested quad in screen
// pixels. A flat segment and gl_FragCoord avoid perspective interpolation
// of distances, including when just one endpoint crosses the near plane.
export const strandVertex = `
flat out vec4 endpoints;
flat out vec2 radii;
out vec4 threadColor;
void strand(vec4 a,vec4 b,vec2 diameter,vec4 first,vec4 last) {
  const float nearPlane=.055;
  endpoints=vec4(0.);
  radii=vec2(0.);
  threadColor=vec4(0.);
  if(max(a.w,b.w)<=nearPlane){gl_Position=vec4(2.,2.,2.,1.);return;}
  if(a.w<nearPlane){
    float t=(nearPlane-a.w)/(b.w-a.w);
    a=mix(a,b,t); first=mix(first,last,t);
  } else if(b.w<nearPlane){
    float t=(nearPlane-b.w)/(a.w-b.w);
    b=mix(b,a,t); last=mix(last,first,t);
  }
  vec2 start=(a.xy/a.w*.5+.5)*resolution;
  vec2 finish=(b.xy/b.w*.5+.5)*resolution;
  endpoints=vec4(start,finish);
  radii=.5*diameter;
  vec2 delta=finish-start;
  vec2 direction=length(delta)>.0001?normalize(delta):vec2(1.,0.);
  vec2 normal=vec2(-direction.y,direction.x);
  int corner=int[6](0,1,2,2,1,3)[gl_VertexID];
  bool end=(corner&1)!=0;
  vec4 p=end?b:a;
  float radius=end?radii.y:radii.x;
  vec2 pad=normal*((corner&2)==0?-1.:1.)+direction*(end?1.:-1.);
  p.xy+=pad*(radius+1.)*2.*p.w/resolution;
  gl_Position=p;
  threadColor=end?last:first;
}
`;
export const strandFragment = `
flat in vec4 endpoints;
flat in vec2 radii;
in vec4 threadColor;
out vec4 result;
void main() {
  vec2 v=endpoints.zw-endpoints.xy, p=gl_FragCoord.xy-endpoints.xy;
  float t=clamp(dot(v,p)/max(dot(v,v),.00001),0.,1.);
  float d=length(p-t*v), r=mix(radii.x,radii.y,t);
  float coverage=clamp((r+.62-d)/1.24,0.,min(1.,2.*r/1.24));
  result=vec4(threadColor.rgb,threadColor.a*coverage);
}
`;
