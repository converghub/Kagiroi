// Vertices are retained on the GPU for the skyline. Only folded paper, sparks,
// light paths and buildings affected by the current frame need to be streamed.
function cityStage(gl,L){
  const camera=`
    uniform vec3 eye;
    uniform mat3 basis;
    uniform vec4 lens;
    uniform vec2 pixels;
    vec3 view(vec3 p){return (p-eye)*basis;}
    vec4 clip(vec3 p){
      vec2 s=p.xy/lens.zw+p.z*(lens.xy-.5);
      return vec4(2.*s,p.z*1.0008-.16,p.z);
    }
  `;
  const haze=`
    uniform float time,day;
    const vec3 sun=vec3(${citySun});
    float hash(vec2 p){
      vec3 v=fract(vec3(p.xyx)*vec3(.1031,.103,.0973));
      v+=dot(v,v.yzx+33.33);return fract((v.x+v.y)*v.z);
    }
    float vein(float x,float width){
      float d=max(fwidth(x),.0001);
      return (1.-smoothstep(width,width+d,abs(fract(x+.5)-.5)))*(1.-smoothstep(.22,.7,d));
    }
    vec3 distanceFog(vec3 c,vec3 p,vec3 v,float dist){
      float gold=pow(max(0.,dot(-v,sun)),9.);
      float deep=1.-smoothstep(-4.3,-.76,p.y);
      float high=smoothstep(7.3,10.,p.y);
      float weight=(.0161-.011*high)*max(0.,dist-7.4);
      float fog=1.-exp(-weight*1.12-deep*(2.67+weight*1.96));
      vec3 mist=mix(vec3(.067,.224,.371),vec3(.538,.742,.804),day);
      mist=mix(mist,vec3(.756,.824,.821),.39*smoothstep(.52,1.,fog));
      mist=mix(mist,vec3(1.09,.829,.647),gold*day*.881);
      mist=mix(mist,vec3(.027,.489,.591),high*.412);
      mist=mix(mist,vec3(.607,.738,.819)*(.636+.43*day),deep*.67);
      return mix(c,mist,fog)+vec3(.969,.457,.19)*gold*day*.119;
    }
  `;
  // A quad keeps its pivot, dimensions and orientation until released.
  // Common code for the colour and shadow passes prevents detached shadows.
  const fragments=`
    layout(location=5) in vec4 chunk;
    uniform vec4 actors[12];
    mat2 rotate(float a){float c=cos(a),s=sin(a);return mat2(c,s,-s,c);}
    vec3 movePlate(vec3 p,inout vec3 n,out float flame){
      flame=0.;
      if(chunk.w<1.)return p;
      vec4 district=actors[int(chunk.w)-1];
      float remain=district.z;
      if(remain>=1.)return p;
      if(remain<=0.)return vec3(district.x,0.,district.y);
      float layer=1.-fract(chunk.w);
      vec3 v=chunk.xyz;
      float h=fract(1481.136*dot(v,vec3(2.93,3.76,-1.13)));
      float q=fract(h*313.759);
      float breakAt=.002+.532*layer+.083*q;
      float k=smoothstep(breakAt,breakAt+.372,1.-remain);
      if(k<=0.)return p;
      bool rising=district.w>0.;
      float flare=smoothstep(.0,.074,k)*(1.-smoothstep(.12,.917,k));
      flame=flare*(.16+.84*q*q)*(abs(district.w)>1.5?-1.:1.);
      float size=(1.-smoothstep(.117,.959,k))*(1.-.68*smoothstep(.0001,.216,k));
      vec3 ray=v-vec3(district.x,0.,district.y);
      float len=max(.113,length(ray.xz));
      vec2 travel=ray.xz/len;
      ray.xz+=travel*k*(rising?4.37:2.81)*(.5+h);
      ray.y+=k*(rising?.31+q*2.83:1.954+q*3.1);
      ray.xz=rotate((rising?1.:-1.)*k*(2.3+h*1.57))*ray.xz;
      vec3 local=p-v;
      mat2 a=rotate((8.*q-3.)*k);
      mat2 b=rotate(k*(14.*h-7.));
      local.xy=a*local.xy;local.xz=b*local.xz;
      n.xy=a*n.xy;n.xz=b*n.xz;
      return vec3(district.x,0.,district.y)+ray+local*size;
    }
  `;
  // Shadow atlas follows the plaza, not the camera. Static while the
  // camera moves, rebuilt on changes of the process geometry only.
  const shadowFrame=`
    vec3 fromSun(vec3 p){
      vec3 f=normalize(vec3(${citySun}));
      vec3 r=normalize(cross(f,vec3(0.,1.,0.)));
      vec3 u=cross(r,f);
      vec3 q=p-vec3(0.,2.3,0.);
      return vec3(dot(q,r),dot(q,u),-dot(q,f)*.61)/10.15;
    }
  `;
  const shadow=L.program(`void main(){}`,shadowFrame+fragments+`
    layout(location=0) in vec3 p;
    void main(){
      vec3 n=vec3(0.);float flame;
      gl_Position=vec4(fromSun(movePlate(p,n,flame)),1.);
    }
  `);
  const shade=gl.createTexture(),caster=gl.createFramebuffer();
  const span=2048;
  gl.bindTexture(gl.TEXTURE_2D,shade);
  gl.texStorage2D(gl.TEXTURE_2D,1,gl.DEPTH_COMPONENT24,span,span);
  for(const k of [gl.TEXTURE_MIN_FILTER,gl.TEXTURE_MAG_FILTER])
    gl.texParameteri(gl.TEXTURE_2D,k,gl.LINEAR);
  for(const k of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T])
    gl.texParameteri(gl.TEXTURE_2D,k,gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_MODE,gl.COMPARE_REF_TO_TEXTURE);
  gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_FUNC,gl.LEQUAL);
  gl.bindFramebuffer(gl.FRAMEBUFFER,caster);
  gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,shade,0);
  gl.drawBuffers([gl.NONE]);gl.readBuffer(gl.NONE);
  if(gl.checkFramebufferStatus(gl.FRAMEBUFFER)!==gl.FRAMEBUFFER_COMPLETE)
    throw Error('Kagiroi depth atlas unavailable');
  gl.bindFramebuffer(gl.FRAMEBUFFER,null);
  const solid=L.program(shadowFrame+haze+`
    in vec3 world,albedo,normal;
    in vec2 uv;
    in vec3 corner;
    flat in int material;
    uniform vec3 eye;
    in float flame;
    uniform highp sampler2DShadow shade;
    uniform vec2 pixels;

    out vec4 o;
    float shadowLight(vec3 p,vec3 n){
      vec3 q=fromSun(p+n*.008)*.5+.5;
      if(any(lessThan(q,vec3(.001)))||any(greaterThan(q,vec3(.999))))return 1.;
      q.z-=.00041;
      const vec2 d=vec2(1.01,-.36)/2048.;
      vec2 t=vec2(-d.y,d.x);
      return .25*(texture(shade,q+vec3(d,0.))+texture(shade,q-vec3(d,0.))+
                  texture(shade,q+vec3(t,0.))+texture(shade,q-vec3(t,0.)));
    }
    vec3 glass(vec3 c,vec3 env,vec3 n,vec3 v){
      // Offset the back of each room independently of the mullions.
      vec2 bay=uv*vec2(7.55,7.35);
      vec2 d=abs(fract(bay)-.5);
      float area=fwidth(bay.x)+fwidth(bay.y);
      float mullion=vein(bay.x,.026),storey=vein(bay.y,.054);
      vec3 ray=reflect(-v,n);
      vec2 at=bay+vec2(ray.z*.49,-v.y*.57);
      float depth=hash(floor(at));
      float door=vein(at.x*2.,.036);
      float ceiling=vein(at.y-.14,.092);
      float fade=1.-smoothstep(.35,1.49,area);
      vec3 room=mix(vec3(.24,.187,.142),vec3(1.24,.863,.386),.12+.89*depth);
      room+=vec3(.46,.412,.35)*ceiling*(.5+depth)*fade;
      room*=1.-.49*door*fade;
      room=mix(vec3(.933,.651,.341),room,.31+.69*fade);
      float u=clamp(.24+.331*ray.y+.17*cos(ray.x*24.),0.,1.);
      vec3 ref=mix(vec3(.084,.231,.297),env,.37+u);
      vec3 glass=mix(room,ref,.061+.331*u+.131*day);
      float line=clamp(.87*mullion+.694*storey,0.,1.);
      vec3 edge=mix(vec3(.13,.171,.212),vec3(.918,.713,.391),clamp(.44-ray.z,0.,1.));
      glass=mix(glass,edge,line);
      return glass+vec3(.139,.067,.014)*(1.-line)+vec3(1.,.69,.391)*pow(max(0.,dot(ray,sun)),7.)*.57;
    }
    vec3 gilding(vec3 ray,vec3 env,vec3 base,float rim){
      float stripe=pow(.5+.5*sin(ray.y*19.+ray.x*8.),3.);
      float reflection=pow(.5+.5*cos(ray.y*6.79+ray.x*3.61),4.);
      float score=vein(uv.x*7.,.036)+vein(uv.y*10.,.043);
      return base*(.64+.36*stripe+.23*rim)+
             vec3(1.,.657,.264)*(reflection*.58+.18*stripe+.24*score)+env*.137;
    }
    vec3 porcelain(vec3 base,vec3 n,vec3 ray,vec3 env){
      vec2 v=uv*vec2(2.33,3.67);
      float edge=vein(v.x,.0021)+vein(v.y,.003);
      float noise=hash(floor(v));
      float light=vein(v.x-.017,.006);
      float split=vein(v.y*2.,.001)*step(.897,noise);
      float speckle=hash(floor(uv*472.))-.5;
      vec3 shell=base*(.961+.044*noise+.024*speckle);
      float band=abs(sin(uv.x*127.+uv.y*1.2));
      shell+=.022*band*band;
      shell*=1.-min(.194,edge*.151+split*.113);
      shell+=vec3(.152,.141,.096)*light;
      return shell+env*(.045+.113*max(ray.y,0.));
    }
    float circuits(vec2 v){
      float tile=hash(floor(v));
      float bit=step(.54,hash(floor(v*4.)));
      return clamp(.51*vein(v.x,.027)+.69*vein(v.y,.017)+.26*bit+.29*tile,0.,1.);
    }
    // Handmade stock. Everything, including the fine strands and foil, is
    // evaluated in crease coordinates so the pattern never swims in a turn.
    float washiNoise(vec2 p){
      vec2 i=floor(p),q=fract(p);
      q=q*q*(3.-2.*q);
      return mix(mix(hash(i),hash(i+vec2(1.,0.)),q.x),
                 mix(hash(i+vec2(0.,1.)),hash(i+1.),q.x),q.y);
    }
    float washiStrand(vec2 p,float px){
      vec2 k=floor(p),z=fract(p)-.5;
      float r=hash(k),a=r*6.283185;
      vec2 d=vec2(cos(a),sin(a));
      vec2 q=vec2(dot(z,d),dot(z,vec2(-d.y,d.x)));
      float arc=abs(q.y+.035*sin(q.x*(5.+r*7.)+a));
      float fibre=(1.-smoothstep(.25,.48,abs(q.x)))*(1.-smoothstep(0.,.009+px,arc));
      return fibre*min(1.,.016/px)*(.47+r*.53);
    }
    float icho(vec2 p,vec2 foot,vec2 dir,float radius,float pixel){
      vec2 a=(p-foot)/radius;
      vec2 q=vec2(dot(a,vec2(-dir.y,dir.x)),dot(a,dir));
      float f=pixel/radius;
      float angle=atan(q.x,max(q.y,.003)),r=length(q);
      // A shallow central notch divides the two fans. The exposed paper
      // between adjacent rays widens naturally toward the outer rim.
      float arch=.948-.227*exp(-10.9*abs(angle))+.024*sin(14.*angle)+.022*cos(29.*angle);
      float blade=max(r-arch,abs(q.x)*.437-q.y*.90);
      float leaf=1.-smoothstep(-f,f,blade);
      float shaft=abs(q.x-.17*q.y*q.y)-.015;
      float stem=1.-smoothstep(-f,f,max(shaft,max(q.y,-.842-q.y)));
      float spacing=f/max(.05,r);
      float rib=abs(fract(angle*9.34+.058*sin(12.*r))-.5);
      float channel=1.-smoothstep(.043,.075+min(.29,8.*spacing),rib);
      float lines=mix(.12,channel,1.-smoothstep(.024,.065,spacing));
      leaf*=1.-.912*lines*smoothstep(.11,.39,r)*(1.-smoothstep(.922,.966,r));
      return max(leaf,stem*min(1.,.037/f));
    }
    float washiBough(vec2 q,float pixel,bool left) {
      float center=left?.222:.682;
      vec2 p=q-vec2(.607,center);
      float y=.116*sin(5.*p.x+.233);
      float line=abs(p.y-y);
      float branch=(1.-smoothstep(0.,.006+pixel,line))*min(1.,.008/pixel);
      float i=floor(p.x*6.);
      float jitter=hash(vec2(i+.01,2.11));
      float k=(i+.48+.24*(jitter-.5))/6.;
      float side=mod(i,2.)>.5?1.:-1.;
      vec2 d=p-vec2(k,.116*sin(5.*k+.233));
      d.y*=side;
      float size=.032+.026*jitter;
      float leaves=icho(d,vec2(.012,.032),vec2(.341,.94),size,pixel);
      float span=smoothstep(.0,.194,p.x)*(1.-smoothstep(1.13,1.46,p.x));
      float twigs=max(branch,leaves)*span;
      // Individual gold flakes between leaves. A cell averages away when
      // the projected flake falls below a pixel, even on a slow camera pan.
      vec2 tile=mat2(.782,.623,-.623,.782)*q*26.;
      vec2 cell=floor(tile),at=fract(tile)-.5;
      float j=hash(cell+5.64);
      float r=.031+.106*j;
      float px=26.*pixel;
      float dotSize=max(abs(at.x),abs(at.y));
      float chips=(1.-smoothstep(r-px,r+px,dotSize))*min(1.,r/px);
      chips*=smoothstep(.65,.825,hash(cell))*exp(-3.27*line);
      return max(chips,twigs)*(1.-smoothstep(.012,.036,pixel));
    }
    vec3 paper(vec3 tint,float sunward,vec3 n,vec3 v) {
      float px=max(.00005,max(fwidth(uv.x),fwidth(uv.y)));
      vec3 d=corner/max(vec3(.00002),fwidth(corner));
      vec3 mask=mod(floor((tint.z+.02)/vec3(1.,2.,4.)),2.);
      float fold=min(d.x,min(d.y,d.z));
      float seam=dot(mask,1.-smoothstep(vec3(.05),vec3(1.66),d));
      float gilt=step(7.5,tint.z);
      float glint=dot(mask,exp(-.234*d));
      vec3 sunRay=normalize(sun);
      float key=dot(n,sunRay),back=max(0.,dot(-v,sunRay));
      float sheen=pow(max(0.,dot(reflect(-v,n),sunRay)),9.);
      float light=smoothstep(-.09,.44,key);
      float hot=.394*light+.35*sunward+.34*sheen;
      float r=.183+.417*tint.x+.054*n.y+.284*light+.111*back*back;
      int stock=int(tint.y+.5);
      float soft=1.-smoothstep(.013,.064,px);
      vec2 p=uv*vec2(1.,1.11);
      float grain=(washiNoise(p*39.)-.5)*(1.-smoothstep(.008,.028,px));
      float fleck=washiNoise(p*113.)*(1.-smoothstep(.004,.013,px));
      float clouds=(washiNoise(p*5.27+1.71)-.5)*.034;
      vec2 silk=mat2(.791,.611,-.611,.791)*p;
      float threads=washiStrand(silk*7.26+sin(uv.yx*18.1)*.137,px*7.26);
      threads+=washiStrand(p*19.31+.36,px*19.31)*.85;
      threads+=washiStrand(silk*32.78-.53,px*32.78)*.71;
      float mottled=clouds+.059*grain+.034*(fleck-.5)+.205*threads;
      r+=mottled*.67;
      vec3 ink=vec3(1.,.227,.169)*r+vec3(.0,.011,.048);
      ink+=vec3(.054,.051,.035)*light+vec3(.54,.47,.36)*mottled;
      ink+=vec3(.066,.043,.021)*sheen;
      vec3 gold=vec3(.901,.549,.217)+vec3(.64,.57,.46)*hot;
      gold+=vec3(.28,.264,.233)*(grain+fleck-.43);
      if(stock==1){
        vec2 q=vec2(abs(uv.x),uv.y);
        float leaf;
        if(uv.x<0.){
          leaf=icho(q,vec2(.979,.884),vec2(.936,-.352),.431,px);
          leaf=max(leaf,icho(q,vec2(1.416,.353),vec2(.824,-.567),.182,px));
          leaf=max(leaf,icho(q,vec2(.825,.783),vec2(.322,-.947),.17,px));
        }else{
          leaf=icho(q,vec2(1.016,.325),vec2(-.377,-.926),.431,px);
          leaf=max(leaf,icho(q,vec2(1.396,.391),vec2(-.514,-.858),.254,px));
          leaf=max(leaf,icho(q,vec2(1.613,.212),vec2(.422,-.906),.14,px));
        }
        float twig=washiBough(q,px,uv.x<0.);
        float trail=abs(q.y-.47-.29*sin(4.*q.x));
        float dust=smoothstep(.825,.949,fleck)*exp(-4.*trail);
        float patina=.71+.19*grain+.27*fleck;
        ink=mix(ink,gold,clamp(max(max(dust,twig),leaf*patina),0.,1.));
        ink*=mix(.61,1.,smoothstep(.19,.819,q.x));
        // A paper-thin warm bounce survives through both folded faces.
        ink+=vec3(.139,.048,.004)*max(-n.y,0.)*(.61+.39*back);
      }else if(stock==2){
        ink=mix(vec3(.619,.46,.385),vec3(1.079,.931,.754),.41+hot*.57+tint.x*.17);
        ink+=vec3(.58,.53,.46)*mottled;
      }else if(stock==3){
        ink=gold;
      }else if(stock==4){
        ink+=vec3(.063,.05,.001);
      }else if(stock==5){
        vec2 p=(uv-vec2(1.706,1.274))*vec2(.94,1.);
        float w=px*.85;
        float outer=(1.-smoothstep(.025-w,.025+w,length(p)))*min(1.,.035/px);
        float inner=1.-smoothstep(.018-w,.018+w,length(p));
        float catchlight=1.-smoothstep(.005-w,.005+w,length(p+vec2(.007,-.006)));
        vec3 pupil=mix(vec3(.102,.019,.013),vec3(1.33,1.12,.74),catchlight);
        ink=mix(ink,mix(gold,pupil,inner),outer);
      }
      // Long ridges catch gold. Most triangle edges have no foil at all.
      float ridge=clamp(seam*(.384+.32*light+.25*back+.417*gilt)*soft,0.,1.);
      ink*=1.-.154*exp(-.63*fold)*soft;
      float transmitted=gilt*soft*(.29+.714*back*back);
      ink+=vec3(.141,.051,.012)*glint*soft*(light+back*back);
      ink+=vec3(.512,.311,.068)*glint*transmitted;
      ink+=vec3(.221,.065,.018)*dot(mask,exp(-.069*d))*transmitted;
      ink=mix(ink,gold+vec3(.639,.589,.4)*transmitted,ridge);
      return max(vec3(.009),ink*mix(.84,1.,day));
    }
    void main(){
      vec3 v=normalize(eye-world),n=normalize(normal);
      if(dot(n,v)<0.)n=-n;
      vec3 ray=reflect(-v,n);
      float high=clamp(ray.y*.5+.5,0.,1.);
      float key=max(0.,dot(n,sun));
      float skylight=.5+.5*n.y;
      float rim=pow(max(0.,1.-dot(n,v)),3.);
      float spec=pow(max(dot(ray,sun),0.),38.);
      vec3 env=mix(vec3(.47,.568,.641),vec3(.091,.461,.59),high);
      env+=vec3(.49,.443,.396)*pow(1.-abs(ray.y),3.);
      env+=vec3(.955,.54,.41)*pow(max(0.,dot(ray,sun)),8.)*day;
      float sunlit=shadowLight(world,n);
      float penumbra=smoothstep(.026,.526,key)*sunlit;
      vec3 ambient=mix(vec3(.229,.234,.253),vec3(.674,.815,.876),pow(skylight,1.28));
      ambient+=vec3(.306,.21,.129)*max(-n.y,0.);
      vec3 light=ambient*(.412+.462*day);
      light+=vec3(1.187,.728,.32)*day*(key*.84+.231*penumbra)*sunlit;
      vec3 c=light*albedo;
      if(material==1)c=glass(c,env,n,v);
      else if(material==2)c=albedo;
      else if(material==4)c=paper(albedo,key,n,v);
      else if(material==5)c=gilding(ray,env,c,rim);
      else if(material==6){
        float flow=pow(max(0.,cos(uv.x*1.33-time*2.19)),11.);
        c=albedo*(.973+.26*flow)+vec3(.143+.19*flow)*circuits(uv*vec2(3.,9.));
      }else if(material==8){
        c=albedo*(.83+.28*key)+vec3(.092,.021,.008);
      }else if(material==9){
        float q=.09*vein(uv.x*21.,.28);
        float mark=vein(uv.x*4.1667-.046,.008)+vein(uv.x*4.1667-.943,.008);
        c=mix(c+albedo*(.253+q),vec3(.89,.523,.182),mark*.78);
      }else if(material==10){
        c=albedo*mix(.739,1.13,circuits(uv*1.98));
        c+=vec3(.132,.12,.08)*vein(uv.y*8.,.032);
      }else if(material==11){
        vec2 q=vec2(uv.x,fract(uv.y));
        float f=clamp(fwidth(uv.x)*.62,.001,.2);
        float leaf=icho(q,vec2(.474,.659),vec2(.194,-.981),.425,f);
        float edge=max(vein(uv.x-.035,.008),vein(uv.x+.035,.008));
        c=mix(c+albedo*.13,vec3(1.015,.661,.191),max(edge,leaf)*.88);
        c+=.013*hash(floor(uv*330.));
      }else c=porcelain(c,n,ray,env);
      if(material!=2&&material!=4){
        if(material<6){
          c+=vec3(1.,.68,.351)*spec*day*.97*sunlit;
          c+=env*(.21*rim);
        }
        float sunward=max(0.,dot(-v,sun));
        c+=vec3(1.,.649,.315)*pow(sunward,13.)*.19*day;
        c=mix(c,vec3(.03,.107,.16)+c*vec3(.322,.488,.641),.49*(1.-day));
        vec3 blaze=flame<0.?vec3(1.48,.531,.182):vec3(.063,.945,1.051);
        c=mix(c,blaze,.91*abs(flame))+vec3(1.04,.676,.248)*(.41+abs(flame)*.61)*abs(flame);
        c=distanceFog(c,world,v,length(world-eye));
      }
      o=vec4(.5*c,1.);
    }`,camera+fragments+`
    layout(location=0) in vec3 point;
    layout(location=1) in vec3 face;
    layout(location=2) in vec3 tint;
    layout(location=3) in vec2 texCoord;
    layout(location=4) in float kind;
    out vec3 world,albedo,normal;
    out vec2 uv;
    out vec3 corner;
    out float flame;
    flat out int material;
    void main(){
      vec3 n=face;
      world=movePlate(point,n,flame);normal=n;albedo=tint;uv=texCoord;material=int(kind);
      corner=vec3(0.);corner[gl_VertexID%3]=1.;
      gl_Position=clip(view(world));
    }`);
  // Expand segments in screen space; triangles remain visible on WebGL
  // implementations where the fixed line width range is exactly one.
  const path=L.program(`
    in vec4 ink;in vec2 across;out vec4 o;
    void main(){
      float d=abs(across.x);
      float coverage=1.-smoothstep(.41,1.,d);
      o=vec4(ink.rgb*.5,ink.w*coverage);
    }`,camera+`
    layout(location=0) in vec3 start;
    layout(location=1) in vec3 end;
    layout(location=2) in vec4 color;
    layout(location=3) in float size;
    out vec4 ink;out vec2 across;
    void main(){
      vec3 a=view(start),b=view(end);
      if(min(a.z,b.z)<=.08){
        gl_Position=vec4(-2.,0.,0.,1.);ink=vec4(0.);across=vec2(0.);return;
      }
      vec4 u=clip(a),v=clip(b);
      float side=(gl_VertexID&1)==0?-1.:1.;
      vec4 pos=gl_VertexID<2?u:v;
      vec2 line=(v.xy/v.w-u.xy/u.w)*pixels;
      vec2 right=line/max(.001,length(line));
      float halfWidth=size*pixels.y/(lens.w*pos.w);
      float w=max(halfWidth,1.);
      pos.xy+=(side*vec2(-right.y,right.x)+(gl_VertexID<2?-.32:.32)*right)*w*2.*pos.w/pixels;
      gl_Position=pos;across=vec2(side,0.);
      ink=vec4(color.rgb,color.a*min(halfWidth+.15,1.));
    }`);
  const sparks=L.program(`
    in vec4 ink;in float shape;
    out vec4 o;
    void main(){
      vec2 f=gl_PointCoord*2.-1.;
      float d=dot(f,f),cloud=exp(-4.5*d)*(1.-smoothstep(.59,1.,d));
      float rays=exp(-abs(f.x*f.y)*129.)*max(0.,1.-sqrt(d))*.37;
      float light=exp(-49.*d)+cloud*.28+shape*rays;
      o=vec4(ink.rgb*.5,ink.a*light);
    }`,camera+`
    layout(location=0) in vec3 p;
    layout(location=1) in vec4 color;
    layout(location=2) in float radius;
    layout(location=3) in float shine;
    out vec4 ink;out float shape;
    void main(){
      vec4 q=clip(view(p));gl_Position=q;
      float w=radius*pixels.y/(lens.w*max(.08,q.w));
      gl_PointSize=clamp(w,1.8,164.);
      shape=shine;ink=vec4(color.rgb,color.a*min(.62+w*.2,1.));
    }`);
  function buffer(program,columns,step,mode){
    const array=gl.createVertexArray(),id=gl.createBuffer();
    const stride=columns.reduce((a,b)=>a+b);
    gl.bindVertexArray(array);gl.bindBuffer(gl.ARRAY_BUFFER,id);
    let offset=0,items=0;
    columns.forEach((width,i)=>{
      gl.enableVertexAttribArray(i);
      gl.vertexAttribPointer(i,width,gl.FLOAT,false,stride*4,offset*4);
      gl.vertexAttribDivisor(i,step);offset+=width;
    });
    gl.bindVertexArray(null);
    return {
      upload(a,staticMesh){
        items=a.length/stride;
        gl.bindBuffer(gl.ARRAY_BUFFER,id);
        gl.bufferData(gl.ARRAY_BUFFER,a instanceof Float32Array?a:new Float32Array(a),staticMesh?gl.STATIC_DRAW:gl.STREAM_DRAW);
      },
      cast(){
        const u=shadow.use();gl.uniform4fv(u["actors[0]"],actors);gl.bindVertexArray(array);gl.drawArrays(gl.TRIANGLES,0,items);
      },
      draw(c){
        if(!items)return;
        const u=program.use();
        if(u.shade){
          L.bind(u.shade,shade,3);gl.uniform4fv(u["actors[0]"],actors);
        }
        gl.uniformMatrix3fv(u.basis,false,c.basis);gl.uniform3fv(u.eye,c.eye);
        gl.uniform4fv(u.lens,c.lens);
        if(u.pixels)gl.uniform2fv(u.pixels,c.pixels);
        if(u.day)gl.uniform1f(u.day,c.day);
        if(u.time)gl.uniform1f(u.time,c.time);
        gl.bindVertexArray(array);
        if(step)gl.drawArraysInstanced(mode,0,4,items);
        else gl.drawArrays(mode,0,items);
      }
    };
  }
  function set(){
    const face=buffer(solid,[3,3,3,2,1,4],0,gl.TRIANGLES);
    const beam=buffer(path,[3,3,4,1],1,gl.TRIANGLE_STRIP);
    const dot=buffer(sparks,[3,4,1,1],0,gl.POINTS);
    return {face,beam,dot,upload(b,still=false){
      face.upload(b.mesh,still);beam.upload(b.beams,still);dot.upload(b.dots,still);
    }};
  }
  const distant=set(),buildings=set(),motion=set(),terminal=set();
  const bg=cityShapes();cityHorizon(bg);distant.upload(bg,true);
  // Keep the station on the set for the directed approach only. An
  // orbiting camera can otherwise pass through the inside of its roof.
  const stop=cityShapes();cityTerminal(stop);terminal.upload(stop,true);
  let prior='',pastShape='';
  const actors=new Float32Array(12*4);
  const batches=[motion,buildings,distant],flyby=[...batches,terminal];
  function submit(c,passes){
    gl.enable(gl.DEPTH_TEST);gl.depthMask(true);gl.depthFunc(gl.LEQUAL);
    gl.disable(gl.BLEND);
    for(const pass of passes)pass.face.draw(c);
    gl.enable(gl.BLEND);gl.blendFunc(gl.SRC_ALPHA,gl.ONE);gl.depthMask(false);
    for(const pass of passes){pass.beam.draw(c);pass.dot.draw(c)}
  }
  return function draw(c,frame){
    const key=frame.fingerprint;
    const signature=JSON.stringify(frame.items.map(({id,c,r,ht,kind})=>[id,c,r,ht,kind]));
    if(signature!==pastShape){
      const b=cityShapes();cityDistrict(b,frame);buildings.upload(b,true);pastShape=signature;prior='';
    }
    if(prior!==key){
      prior=key;
      frame.items.forEach(({c,intact,rise,kind},i)=>{
        actors.set([c[0],c[2],intact,(rise>0?1:-1)*(kind+1)],4*i);
      });
      gl.bindFramebuffer(gl.FRAMEBUFFER,caster);gl.viewport(0,0,span,span);
      gl.disable(gl.BLEND);gl.enable(gl.DEPTH_TEST);gl.depthMask(true);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      gl.enable(gl.POLYGON_OFFSET_FILL);gl.polygonOffset(1.,1.);
      buildings.face.cast();gl.disable(gl.POLYGON_OFFSET_FILL);
    }
    const m=cityShapes();
    cityPulse(m,c,frame);
    cityFlight(m,c);
    motion.upload(m);
    L.resume();submit(c,c.film&&frame.paired?flyby:batches);
  };
}
