// The distant cumulus painting is a fixed environment map. The lower cloud
// bank is a sunlit volume in world coordinates, with parallax under the bird.
// World units are shared with the ground stations and the 288 × 144
// Natural Earth mask that Dawn uses for the network globe.
const citySun=[.11797,.17080,-.97822];
function citySky(gl,L,wake) {
  const plate=document.getElementById('cumulus');
  const panorama=L.texture(1,1,gl.CLAMP_TO_EDGE,new Uint8Array([92,172,209,255]));
  function skies(){
    if(!plate.naturalWidth||gl.isContextLost())return;
    gl.bindTexture(gl.TEXTURE_2D,panorama);
    gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA8,gl.RGBA,gl.UNSIGNED_BYTE,plate);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.LINEAR_MIPMAP_LINEAR);
    gl.generateMipmap(gl.TEXTURE_2D);
  }
  if(plate.complete)skies();
  else plate.addEventListener('load',()=>{skies();wake()},{once:true});
  const terrain=atob('EARTH_DATA'),land=new Uint8Array(288*144*4);
  for(let i=0;i<288*144;i++){
    land[4*i]=(terrain.charCodeAt(i>>3)>>(i&7)&1)*255;land[4*i+3]=255;
  }
  const globe=L.texture(288,144,gl.REPEAT,land);
  const data=new Uint8Array(64**3*4);
  let word=0x53bc65a7;
  for(let i=0;i<data.length;i++){
    word^=word<<13;word^=word>>>17;word^=word<<5;data[i]=word>>>24;
  }
  const noise=gl.createTexture(),t=gl.TEXTURE_3D;
  gl.bindTexture(t,noise);
  for(const key of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T,gl.TEXTURE_WRAP_R])gl.texParameteri(t,key,gl.REPEAT);
  for(const key of [gl.TEXTURE_MIN_FILTER,gl.TEXTURE_MAG_FILTER])gl.texParameteri(t,key,gl.LINEAR);
  gl.texImage3D(t,0,gl.RGBA8,64,64,64,0,gl.RGBA,gl.UNSIGNED_BYTE,data);
  const screen=L.program(`
    in vec2 uv;
    out vec4 o;
    uniform sampler2D clouds,land;
    uniform sampler3D field;
    uniform mat3 basis;
    uniform vec4 lens;
    uniform vec3 eye;
    uniform float time,day;
    const vec3 sun=vec3(${citySun});
    const float tau=6.283185307;
    vec4 n(vec3 p){return textureLod(field,p/64.,0.);}
    float hash(vec2 p){
      vec3 v=fract(vec3(p.xyx)*vec3(.1031,.103,.0973));
      v+=dot(v,v.yzx+33.33);return fract((v.x+v.y)*v.z);
    }
    float grid(float v){
      float d=max(.0001,fwidth(v));
      return (1.-smoothstep(.002,.002+d,abs(fract(v+.5)-.5)))*(1.-smoothstep(.09,.65,d));
    }
    vec3 orbit(vec3 d,vec3 sky){
      vec3 q=vec3(48.,20.,14.)-eye;
      float h=dot(d,q),radius=18.;
      vec3 p=h*d-q;
      float r=length(p)/radius,dist=abs(r-1.);
      vec3 a=normalize(p-d*radius*sqrt(max(0.,1.-r*r)));
      a.xy=mat2(.954,-.3,.3,.954)*a.xy;
      vec2 st=vec2((atan(a.x,a.z)+time*.026+1.76)/tau+.5,asin(clamp(a.y,-1.,1.))/3.14159265+.5);
      vec2 dots=st*vec2(288.,144.);
      float isLand=texture(land,(floor(dots)+.5)/vec2(288.,144.)).r;
      float g=hash(floor(dots)),e=length(fract(dots)-.5);
      float line=grid(st.x*24.)+grid(st.y*12.);
      float city=isLand*(1.-smoothstep(.14,.4,e));
      float blink=.75+.25*sin(g*81.+time*2.);
      vec3 body=mix(sky,vec3(0.,.37,.53),.063+.077*r);
      vec3 iris=vec3(.42,.96,.99);
      body+=iris*(.04*isLand+.061*line+.127*pow(min(r,1.),7.));
      body+=city*vec3(.28,.55,.68)*(.11+.31*g)*blink;
      body+=(1.-smoothstep(0.,.26,e))*step(.987,g)*vec3(.95,.72,.41)*blink;
      vec3 rim=iris*(.11*exp(-25.*dist)+.16*exp(-268.*dist));
      return h<0.?sky:mix(body,sky,smoothstep(.997,1.,r))+rim;
    }
    float density(vec3 p){
      vec3 q=p*vec3(.173,.243,.173);
      vec4 root=n(q*.79);
      q+=root.xyz*.297;
      float level=p.y+11.34-6.6*(root.x-.44);
      float detail=2.87*(n(q*2.38).y-.5)+1.76*(n(q*5.31).z-.5);
      detail+=.915*(n(q*11.71).w-.5)+.66*(n(q*27.74).w-.47);
      return clamp(.49-level*.345+detail*.407,0.,1.);
    }
    vec3 billows(vec3 ray,vec3 bg){
      // Integrate a finite horizontal slab down to its opaque floor.
      float u=-ray.y;
      if(u<.086)return bg;
      float depth=max(.001,(eye.y+5.83)/u);
      float fog=min(1.,smoothstep(.12,.652,u)*1.08);
      if(depth>=104.||fog<=.001)return bg;
      float stride=clamp(.41/u,.325,.98);
      vec3 p=eye+vec3(.042,0.,.016)*time;
      float jitter=fract(52.982*fract(dot(gl_FragCoord.xy,vec2(.06711,.005838))));
      depth+=stride*jitter;
      float alpha=1.,forward=max(0.,dot(ray,sun));
      vec3 cloud=vec3(0.),key=normalize(sun+vec3(0.,.46,0.));
      for(int i=0;i<32;i++){
        vec3 at=p+ray*depth;
        float den=density(at);
        if(den>.002){
          float d=density(at+key*.71),e=density(at+key*2.7);
          float porous=clamp(.68+den-d*1.34-.81*e,.0,1.);
          float silver=pow(max(0.,1.-d),4.)*(1.-den);
          float k=clamp((at.y+13.)*.125,0.,1.);
          vec3 under=mix(vec3(.16,.37,.51),vec3(.739,.824,.865),k);
          vec3 color=mix(under,vec3(1.06,.85,.68),porous*.86);
          color+=vec3(.58,.354,.195)*silver*(.29+.72*forward);
          float stepAlpha=1.-exp(-stride*den*2.84);
          cloud+=alpha*stepAlpha*color;
          alpha*=1.-stepAlpha;
          if(alpha<.003)break;
        }
        depth+=stride;
      }
      cloud+=alpha*vec3(.58,.734,.787);
      return mix(bg,cloud,fog*.913);
    }
    void main(){
      vec3 d=normalize(basis*vec3((uv-lens.xy)*lens.zw,1.));
      float altitude=asin(clamp(d.y,-1.,1.));
      float azimuth=atan(d.x,-d.z);
      float x=mod(azimuth-.12+.1358*2.248+.25,tau)-.25;
      float y=.5455-altitude/.901;
      float onPlate=smoothstep(-.003,.166,x)*(1.-smoothstep(2.08,2.248,x));
      // The opposite arc is lit by the clear part of the same atmosphere.
      float side=.58+.405*sin(azimuth+.90);
      vec2 uv1=vec2(x/2.248,y),uv2=vec2(side,y+.084*sin(azimuth*4.)*(y-.5455));
      vec3 sky=mix(textureLod(clouds,uv2,0.).rgb,textureLod(clouds,uv1,0.).rgb,onPlate);
      vec3 top=mix(vec3(.017,.321,.456),vec3(.012,.135,.287),smoothstep(.36,1.22,altitude));
      sky=mix(sky,top,1.-smoothstep(-.008,.128,y));
      vec3 base=vec3(.622,.756,.792);
      sky=mix(sky,base,smoothstep(.91,1.066,y));
      float dSun=length(d-sun),a=exp(-dSun*6.);
      sky+=vec3(.87,.445,.219)*a*.146+vec3(1.3,1.1,.74)*exp(-dSun*172.);
      sky=orbit(d,sky);
      sky=billows(d,sky);
      vec3 dark=vec3(.015,.097,.204)+sky*vec3(.41,.543,.678);
      dark+=vec3(.11,.06,.067)*a;
      sky=mix(dark,sky,day);
      o=vec4(.5*sky,1.);
    }`);
  return function draw(camera){
    const a=screen.use();
    gl.uniformMatrix3fv(a.basis,false,camera.basis);
    gl.uniform4fv(a.lens,camera.lens);gl.uniform3fv(a.eye,camera.eye);
    gl.uniform1f(a.day,camera.day);gl.uniform1f(a.time,camera.time);
    L.bind(a.field,noise,0,t);L.bind(a.clouds,panorama,1);L.bind(a.land,globe,2);
    L.cover();
  };
}
