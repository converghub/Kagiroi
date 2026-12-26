const header = `#version 300 es
precision highp float;
precision highp int;
`;
const vertex = `
out vec2 uv;
void main(){
  uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
  gl_Position=vec4(uv*2.-1.,0.,1.);
}
`;
const prefix = `
in vec2 uv;
uniform sampler2D source;
uniform vec2 stepUV;
uniform float ink;
out vec4 result;
`;
const prefilter = prefix + `
vec3 bright(vec3 c) {
  // Bright lights keep their own hue. Warm paper is diffuse in the ink
  // district, so isolate its gold tracery by saturation before diffusion.
  vec3 energy=c*c;
  float y=dot(energy,vec3(.2126,.7152,.0722));
  float gold=smoothstep(.1,.48,c.r-c.b);
  float weight=smoothstep(.18,.78,y+.10*max(max(energy.r,energy.g),energy.b));
  return energy*weight*mix(1.,gold,ink);
}
void main(){
  vec3 sum=vec3(0.);
  for(int j=0;j<4;j++) for(int i=0;i<4;i++){
    vec2 d=vec2(i,j)-1.5;
    sum+=bright(texture(source,uv+d*stepUV).rgb);
  }
  result=vec4(sum*(1./16.),1.);
}
`;
// Nine bilinear taps at 0 and ±1.2 texels evaluate the separable
// [1,4,6,4,1] filter. Two scales preserve a close halo and a softer veil.
const diffuse = prefix + `
vec3 row(vec2 p) {
  vec2 d=vec2(stepUV.x,0.);
  return .375*texture(source,p).rgb+
      .3125*(texture(source,p+d).rgb+texture(source,p-d).rgb);
}
void main(){
  vec2 d=vec2(0.,stepUV.y);
  result=vec4(.375*row(uv)+.3125*(row(uv+d)+row(uv-d)),1.);
}
`;
// Light of the core, drawn out toward the edges past whatever stands in it.
const scatter = prefix + `
uniform vec2 focus;
void main(){
  vec2 d=(focus-uv)*(.86/26.),p=uv;
  vec3 sum=vec3(0.);
  float w=1.;
  for(int i=0;i<26;i++){sum+=texture(source,p).rgb*w;w*=.945;p+=d;}
  result=vec4(sum*(1./13.),1.);
}
`;
const develop = prefix + `
uniform sampler2D tight;
uniform sampler2D wide;
uniform sampler2D rays;
uniform vec2 focus;
uniform float shine,rush,reach;
// Eight taps on a ring that is turned off the pixel grid.
const vec2 ring[4]=vec2[4](vec2(1.,.41),vec2(-.41,1.),vec2(.71,-.71),vec2(.27,.65));
void main(){
  vec4 here=texture(source,uv);
  vec3 c=here.rgb;
  float soft=1.-here.a;
  if(soft>.02&&reach>0.){
    // Air between the eye and the distance: edges there lose their bite.
    // Only what is as far away takes part, so nothing near bleeds into it.
    vec2 r=stepUV*reach*soft;
    vec4 sum=vec4(c,1.);
    for(int i=0;i<4;i++){
      vec2 o=ring[i]*r;
      vec4 p=texture(source,uv+o),q=texture(source,uv-o);
      float a=.8*min(1.,(1.-p.a)/soft),b=.8*min(1.,(1.-q.a)/soft);
      sum+=vec4(p.rgb*a+q.rgb*b,a+b);
    }
    c=sum.rgb/sum.a;
  }
  if(rush>.004){
    // At speed the edges of the picture run past the eye, split by color.
    vec2 q=uv-.5;
    vec2 d=q*dot(q,q)*rush*.15;
    vec3 s=c;
    for(int i=1;i<7;i++){
      vec2 p=uv-d*(float(i)/6.);
      s+=vec3(texture(source,p-d*.12).r,texture(source,p).g,texture(source,p+d*.12).b);
    }
    c=s/7.;
  }
  vec3 a=texture(tight,uv).rgb;
  vec3 b=texture(wide,uv).rgb;
  vec3 radiance=c*c;
  vec3 haze=.095*a+.14*b;
  // Roll off broad, bright sources without shifting the halo's hue.
  haze/=1.+5.*max(max(haze.r,haze.g),haze.b);
  if(shine>0.)haze+=texture(rays,uv).rgb*shine*mix(.5,.34,ink);
  vec3 color=sqrt(radiance+(1.-radiance)*haze);
  vec2 p=uv*2.-1.;
  float r=dot(p,p);
  float aperture=1.-mix(.077,.036,ink)*r*r;
  result=vec4(color*aperture,1.);
}
`;

// Optional light diffusion. The city stays at native resolution and the
// HUD remains on its own surface. All reads are from GPU-resident textures.
export function photographicLens(gl,programs) {
  let width=0,height=0,stages,layers=[],far=null; // null: not asked for yet, false: no storage
  function release(){
    for(const {fbo,texture} of layers){
      if(fbo)gl.deleteFramebuffer(fbo);
      if(texture)gl.deleteTexture(texture);
    }
    layers=[];far=null;
  }
  function layer(w,h,type){
    const fbo=gl.createFramebuffer(),texture=gl.createTexture();
    layers.push({w,h,fbo,texture});
    if(!fbo||!texture)return false;
    gl.bindTexture(gl.TEXTURE_2D,texture);
    gl.texStorage2D(gl.TEXTURE_2D,1,type,w,h);
    for(const k of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T])
      gl.texParameteri(gl.TEXTURE_2D,k,gl.CLAMP_TO_EDGE);
    for(const k of [gl.TEXTURE_MAG_FILTER,gl.TEXTURE_MIN_FILTER])
      gl.texParameteri(gl.TEXTURE_2D,k,gl.LINEAR);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,fbo);
    gl.framebufferTexture2D(gl.DRAW_FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
    return gl.checkFramebufferStatus(gl.DRAW_FRAMEBUFFER)===gl.FRAMEBUFFER_COMPLETE;
  }
  function resize(w,h){
    release();width=w;height=h;
    if(!w||!h)return;
    // A multisample resolve must keep the same format AND dimensions.
    // Filtering starts after the resolve, never on a scaled blit.
    if(gl.getError()!==gl.NO_ERROR)throw Error('描画を開始できません。');
    if(!stages) {
      const make=programs(header);
      stages=[make(vertex,prefilter),make(vertex,diffuse),make(vertex,develop),make(vertex,scatter)];
    }
    let available=layer(w,h,gl.RGBA8);
    for(const div of [4,4,8,16]) if(available)
      available=layer(Math.ceil(w/div),Math.ceil(h/div),gl.RGBA8);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
    gl.bindTexture(gl.TEXTURE_2D,null);
    const err=gl.getError();
    if(err!==gl.NO_ERROR&&err!==gl.OUT_OF_MEMORY){
      release();
      throw Error('光学効果の描画面を初期化できません。');
    }
    if(!available||err!==gl.NO_ERROR)release();
  }
  function set(index,location,map){
    gl.activeTexture(gl.TEXTURE0+index);
    gl.bindTexture(gl.TEXTURE_2D,map.texture);
    gl.uniform1i(location,index);
  }
  function draw(stage,to,from,ink,dx=0,dy=0,optics=null){
    gl.bindFramebuffer(gl.FRAMEBUFFER,to?.fbo??null);
    gl.viewport(0,0,to?.w??width,to?.h??height);
    const u=stages[stage]();
    set(0,u.source,from);
    if(u.stepUV)gl.uniform2f(u.stepUV,dx,dy);
    if(u.ink)gl.uniform1f(u.ink,ink?1:0);
    if(stage===2){
      set(1,u.tight,layers[2]);
      set(2,u.wide,layers[4]);
      if(far)set(3,u.rays,far);
      if(u.shine)gl.uniform1f(u.shine,far?optics?.shine??0:0);
      if(u.rush)gl.uniform1f(u.rush,optics?.rush??0);
      if(u.reach)gl.uniform1f(u.reach,optics?.reach??0);
    }
    if(u.focus&&optics)gl.uniform2f(u.focus,...optics.focus);
    gl.drawArrays(gl.TRIANGLES,0,3);
  }
  // Asked before the frame is drawn: its samples must match the first layer.
  function ready(w,h){
    if(w!==width||h!==height)resize(w,h);
    return layers.length>0;
  }
  function present(w,h,ink,optics=null,resolved=null){
    // A failed allocation leaves the caller's multisampled source intact.
    if(!ready(w,h))return false;
    if(optics?.shine>.01 && far===null) {
      // The rays are a luxury: without storage for them the rest goes on.
      const kept=layers.length;
      if(layer(Math.ceil(w/8),Math.ceil(h/8),gl.RGBA8) && gl.getError()===gl.NO_ERROR)far=layers[kept];
      else far=false;
    }
    const lit=Boolean(far && optics?.shine>.01);
    const [scene,bright,near,mid,veil]=layers;
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,scene.fbo);
    gl.blitFramebuffer(0,0,w,h,0,0,w,h,gl.COLOR_BUFFER_BIT,gl.NEAREST);
    resolved?.();
    gl.disable(gl.BLEND);gl.disable(gl.DEPTH_TEST);
    draw(0,bright,scene,ink,.25/bright.w,.25/bright.h);
    draw(1,near,bright,ink,1.2/bright.w,1.2/bright.h);
    draw(1,mid,near,ink,2.2/near.w,2.2/near.h);
    draw(1,veil,mid,ink,2.75/mid.w,2.2/mid.h);
    if(lit)draw(3,far,mid,ink,0,0,optics);
    draw(2,null,scene,ink,1/w,1/h,optics&&{...optics,shine:lit?optics.shine:0});
    gl.bindVertexArray(null);
    for(let i=far?3:2;i>=0;i--){
      gl.activeTexture(gl.TEXTURE0+i);
      gl.bindTexture(gl.TEXTURE_2D,null);
    }
    return true;
  }
  return {ready,present,close:release};
}
