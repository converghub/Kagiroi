// Shared GPU resources. The offline file is usable without extensions, network
// fetches or a floating point render target. RGB reserves headroom for lights.
function cityLight(gl) {
  const vertex=`
  out vec2 uv;
  void main(){
    uv=vec2((gl_VertexID<<1)&2,gl_VertexID&2);
    gl_Position=vec4(uv*2.-1.,0.,1.);
  }`;
  const header=`#version 300 es
  precision highp float;
  precision highp int;
  precision highp sampler3D;
  `;
  function program(fs,vs=vertex){
    const p=gl.createProgram();
    for(const [type,source] of [[gl.VERTEX_SHADER,vs],[gl.FRAGMENT_SHADER,fs]]) {
      const s=gl.createShader(type);
      gl.shaderSource(s,header+source);gl.compileShader(s);
      gl.attachShader(p,s);gl.deleteShader(s);
    }
    gl.linkProgram(p);
    if(!gl.getProgramParameter(p,gl.LINK_STATUS)){
      const reason=[...gl.getAttachedShaders(p).map(s=>gl.getShaderInfoLog(s)),gl.getProgramInfoLog(p)];
      gl.deleteProgram(p);throw Error('Kagiroi shader: '+reason.join(' '));
    }
    const u={};
    for(let i=0;i<gl.getProgramParameter(p,gl.ACTIVE_UNIFORMS);i++){
      const key=gl.getActiveUniform(p,i).name;
      u[key]=gl.getUniformLocation(p,key);
    }
    return {use(){gl.useProgram(p);return u},free:()=>gl.deleteProgram(p)};
  }
  function texture(w,h,wrap=gl.CLAMP_TO_EDGE,data=null){
    const id=gl.createTexture(),target=gl.TEXTURE_2D;
    gl.bindTexture(target,id);
    gl.texParameteri(target,gl.TEXTURE_MIN_FILTER,gl.LINEAR);
    gl.texParameteri(target,gl.TEXTURE_MAG_FILTER,gl.LINEAR);
    gl.texParameteri(target,gl.TEXTURE_WRAP_S,wrap);
    gl.texParameteri(target,gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE);
    gl.texImage2D(target,0,gl.RGBA8,w,h,0,gl.RGBA,gl.UNSIGNED_BYTE,data);
    return id;
  }
  function bind(loc,id,i=0,target=gl.TEXTURE_2D){
    gl.activeTexture(gl.TEXTURE0+i);gl.bindTexture(target,id);gl.uniform1i(loc,i);
  }
  function target(w,h,{samples=0,z=false,readDepth=false,wrap}={}){
    const id=gl.createFramebuffer(),f=gl.FRAMEBUFFER;
    gl.bindFramebuffer(f,id);
    const attachments=[];
    function add(fmt,kind){
      const rb=gl.createRenderbuffer();gl.bindRenderbuffer(gl.RENDERBUFFER,rb);
      if(samples)gl.renderbufferStorageMultisample(gl.RENDERBUFFER,samples,fmt,w,h);
      else gl.renderbufferStorage(gl.RENDERBUFFER,fmt,w,h);
      gl.framebufferRenderbuffer(f,kind,gl.RENDERBUFFER,rb);
      attachments.push(rb);
    }
    const tex=samples?null:texture(w,h,wrap);
    if(tex)gl.framebufferTexture2D(f,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,tex,0);
    else add(gl.RGBA8,gl.COLOR_ATTACHMENT0);
    let depth;
    if(readDepth){
      depth=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,depth);
      gl.texStorage2D(gl.TEXTURE_2D,1,gl.DEPTH_COMPONENT24,w,h);
      for(const k of [gl.TEXTURE_MIN_FILTER,gl.TEXTURE_MAG_FILTER])
        gl.texParameteri(gl.TEXTURE_2D,k,gl.NEAREST);
      for(const k of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T])
        gl.texParameteri(gl.TEXTURE_2D,k,gl.CLAMP_TO_EDGE);
      gl.framebufferTexture2D(f,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,depth,0);
    }else if(z)add(gl.DEPTH_COMPONENT24,gl.DEPTH_ATTACHMENT);
    if(gl.checkFramebufferStatus(f)!==gl.FRAMEBUFFER_COMPLETE)
      throw Error('Kagiroi framebuffer unavailable');
    return {id,w,h,tex,depth,
      start(){gl.bindFramebuffer(f,id);gl.viewport(0,0,w,h)},
      free(){
        gl.deleteFramebuffer(id);if(tex)gl.deleteTexture(tex);
        if(depth)gl.deleteTexture(depth);
        for(const rb of attachments)gl.deleteRenderbuffer(rb);
      }
    };
  }
  const cover=()=>{gl.bindVertexArray(null);gl.drawArrays(gl.TRIANGLES,0,3)};
  // Pyramid of overlapping footprints. Keep the broad penumbra separate
  // from the bright centre so a single window is still legible at 4K.
  const reduce=program(`
    in vec2 uv;out vec4 o;
    uniform sampler2D image;
    uniform bool first;
    vec3 tap(vec2 p,vec2 stepSize){
      vec3 c=texture(image,uv+p*stepSize).rgb;
      if(first){
        float l=max(c.r,max(c.g,c.b));
        c*=smoothstep(.488,.714,l)*.79;
      }
      return c;
    }
    void main(){
      vec2 d=1./vec2(textureSize(image,0));
      vec3 c=tap(vec2(0.),d)*.2;
      for(int i=0;i<4;i++){
        vec2 p=vec2(i&1,i>>1)*2.-1.;
        c+=tap(p*.75,d)*.115+tap(p*1.83,d)*.035;
        c+=tap(vec2(p.x+p.y,p.x-p.y),d)*.05;
      }
      o=vec4(c,1.);
    }`);
  const grade=program(`
    in vec2 uv;out vec4 o;
    uniform sampler2D image,b0,b1,b2,b3,b4;
    uniform vec2 source;
    uniform float strength;
    uniform highp sampler2D zbuf;
    uniform vec2 focal;
    float reciprocal(vec2 q){
      return max(.005,(1.0004-texture(zbuf,q).r)*12.5);
    }
    // Opposing taps give a small contact shadow at a railing or eave.
    // Ignore large jumps through empty space across a silhouette.
    float contact(vec2 p){
      float z=1./reciprocal(p);
      if(z<3.8||z>39.)return 0.;
      float h=float(textureSize(image,0).y);
      vec2 scale=vec2(h/float(textureSize(image,0).x),1.);
      vec2 axis=vec2(.949,.315);
      float dark=0.;
      for(int i=0;i<7;i++){
        vec2 offset=axis*scale*(1.65/h+.0022*float(i)/7.);
        float r=length(offset)*z,maxZ=.13+6.2*r;
        vec2 gap=z-1./vec2(reciprocal(p+offset),reciprocal(p-offset));
        vec2 slope=gap/(abs(gap)+r);
        slope*=1.-smoothstep(maxZ,maxZ*3.,abs(gap));
        dark+=clamp(.64*(slope.x+slope.y)-.1,0.,1.);
        axis=mat2(.527,.85,-.85,.527)*axis;
      }
      return dark/7.;
    }
    // Inverse distance from the focus plane controls the radius of
    // the aperture. Exclude foreground taps when sampling the skyline.
    vec3 focus(vec2 at){
      vec3 center=texture(image,at).rgb;
      float z=reciprocal(at);
      float radius=clamp((focal.x-z)*focal.y,-.00058,.0029);
      if(abs(radius)<.00015)return center;
      vec2 footprint=abs(radius)*vec2(1.,1.43);
      footprint.x*=float(textureSize(image,0).y)/float(textureSize(image,0).x);
      vec2 p=vec2(.71,.7042);
      vec3 color=center*.72;
      float total=.72;
      for(int j=0;j<15;j++){
        p=mat2(-.7374,.6755,-.6755,-.7374)*p;
        vec2 q=at+p*sqrt((float(j)+.62)/15.)*footprint;
        vec3 c=texture(image,q).rgb;
        float near=reciprocal(q)-z;
        float visible=1.-smoothstep(.022,.052,near);
        float w=(.53+dot(c,c)*.81)*visible;
        total+=w;color+=c*w;
      }
      return color/total;
    }
    vec3 halo(sampler2D tex){
      vec2 t=vec2(.71)/vec2(textureSize(tex,0));
      return .25*(texture(tex,uv+t).rgb+texture(tex,uv-t).rgb+
                  texture(tex,uv+vec2(t.x,-t.y)).rgb+texture(tex,uv+vec2(-t.x,t.y)).rgb);
    }
    void main(){
      vec3 c=focus(uv)*2.;
      c*=1.-vec3(.704,.601,.478)*contact(uv);
      vec3 glow=halo(b0)*.23+halo(b1)*.23+halo(b2)*.28+halo(b3)*.38+halo(b4)*.55;
      vec2 q=2.*uv-1.,f=uv-source;
      float d=length(f),flare=max(0.,1.-length(f*vec2(.65,1.6)));
      float light=length(texture(b3,source).rgb);
      vec3 streak=vec3(1.,.72,.45)*exp(-abs(f.y)*320.)*exp(-abs(f.x)*8.);
      float ring=smoothstep(.09,.104,d)*(1.-smoothstep(.107,.119,d));
      c+=(streak*.19+flare*flare*.07+ring*.035)*light*strength;
      c+=glow*vec3(1.06,.94,.922)*.241;
      c*=1.018-.039*dot(q,q);
      c=max(c-.008,0.)*1.01;
      // Gentle shoulder for direct sunlight and fine emissive lines.
      vec3 t=max(c-.86,0.);
      c=min(c,.86)+t/(1.+t*6.59);
      float grain=fract(52.982*fract(dot(gl_FragCoord.xy,vec2(.06711,.005838))));
      o=vec4(c+(grain-.5)*.006,1.);
    }`);
  let main,resolved,layers;
  function start(w,h){
    if(!main||main.w!==w||main.h!==h){
      if(main){
        main.free();if(resolved!==main)resolved.free();
        for(const pass of layers)pass.free();
      }
      const counts=gl.getInternalformatParameter(gl.RENDERBUFFER,gl.RGBA8,gl.SAMPLES);
      const depths=gl.getInternalformatParameter(gl.RENDERBUFFER,gl.DEPTH_COMPONENT24,gl.SAMPLES);
      const samples=[4,2].find(n=>counts.includes(n)&&depths.includes(n)&&w*h*n<38000000)||0;
      main=target(w,h,{samples,z:true,readDepth:!samples});
      resolved=samples?target(w,h,{readDepth:true}):main;
      layers=Array.from({length:5},(_,i)=>target(Math.max(1,w>>(i+1)),Math.max(1,h>>(i+1))));
    }
    main.start();gl.disable(gl.DEPTH_TEST);gl.disable(gl.BLEND);
    gl.depthMask(true);gl.clear(gl.DEPTH_BUFFER_BIT);
  }
  function finish(sun,strength,focal){
    const {w,h}=main;
    gl.disable(gl.DEPTH_TEST);gl.disable(gl.BLEND);gl.depthMask(true);
    if(main!==resolved){
      gl.bindFramebuffer(gl.READ_FRAMEBUFFER,main.id);gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,resolved.id);
      gl.blitFramebuffer(0,0,w,h,0,0,w,h,gl.COLOR_BUFFER_BIT|gl.DEPTH_BUFFER_BIT,gl.NEAREST);
    }
    let input=resolved;
    const a=reduce.use();
    for(const pass of layers){
      pass.start();bind(a.image,input.tex);gl.uniform1i(a.first,input===resolved);
      cover();input=pass;
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);gl.viewport(0,0,w,h);
    const b=grade.use();bind(b.image,resolved.tex);
    layers.forEach((pass,i)=>bind(b['b'+i],pass.tex,i+1));
    bind(b.zbuf,resolved.depth,6);gl.uniform2fv(b.focal,focal);
    gl.uniform2fv(b.source,sun);gl.uniform1f(b.strength,strength);
    cover();gl.activeTexture(gl.TEXTURE0);
  }
  return {program,bind,texture,target,cover,start,finish,resume:()=>main.start()};
}
