import { photographicLens } from './lens.mjs';
import { sceneTarget } from './samples.mjs';

function rendererName(gl) {
  const info=gl.getExtension('WEBGL_debug_renderer_info');
  return String(gl.getParameter(info?info.UNMASKED_RENDERER_WEBGL:gl.RENDERER));
}
// One context per viewport. Materials are shared across layers of the same
// scene. Vertex layouts, vertex/index buffers and instance divisors belong to
// the mesh. All GPU objects are retired together on loss or unmount.
export function sceneDevice(canvas) {
  // The world is drawn into its own multisampled target. The canvas itself
  // only receives the finished picture: samples there would be stored and
  // resolved a second time in every frame.
  const gl=canvas.getContext('webgl2',{alpha:false,antialias:false,depth:true,powerPreference:'high-performance',preserveDrawingBuffer:false});
  if (!gl) return null;
  const target=sceneTarget(gl);
  const dispose=[], materials=new Map();
  let closed=false;
  function owned(value,free) {
    if (!value) throw Error('描画領域を確保できません。');
    dispose.push(()=>free.call(gl,value));
    return value;
  }
  function close() {
    closed=true;
    lens.close();
    target.close();
    materials.clear();
    while(dispose.length) dispose.pop()();
  }
  function material(header,vertex,fragment) {
    const key=header+'\0'+vertex+'\0'+fragment;
    if (materials.has(key)) return materials.get(key);
    const program=owned(gl.createProgram(),gl.deleteProgram);
    for(const [kind,source] of [[gl.VERTEX_SHADER,vertex],[gl.FRAGMENT_SHADER,fragment]]) {
      const shader=owned(gl.createShader(kind),gl.deleteShader);
      gl.shaderSource(shader,header+source);
      gl.compileShader(shader);
      gl.attachShader(program,shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program,gl.LINK_STATUS)) {
      const logs=gl.getAttachedShaders(program).map(shader=>gl.getShaderInfoLog(shader));
      throw Error([gl.getProgramInfoLog(program),...logs].filter(Boolean).join('\n')||'シェーダを準備できません。');
    }
    const uniforms={};
    for (let i=0,n=gl.getProgramParameter(program,gl.ACTIVE_UNIFORMS);i<n;i++) {
      const {name}=gl.getActiveUniform(program,i);
      uniforms[name]=gl.getUniformLocation(program,name);
    }
    const entry={program,uniforms};
    materials.set(key,entry);
    return entry;
  }
  function buffer(target,bytes) {
    const vbo=owned(gl.createBuffer(),gl.deleteBuffer);
    gl.bindBuffer(target,vbo);
    gl.bufferData(target,bytes,gl.STATIC_DRAW);
    return vbo;
  }
  // Each attribute describes [components, scalar type, byte stride, offset,
  // instance divisor]. A material without a mesh uses gl_VertexID directly.
  const programs=header=>(vertex,fragment,attributes=[],data=null,indices=null)=>{
    const {program,uniforms}=material(header,vertex,fragment);
    let vbo;
    function layout(first,step) {
      const vao=owned(gl.createVertexArray(),gl.deleteVertexArray);
      gl.bindVertexArray(vao);
      if(vbo) gl.bindBuffer(gl.ARRAY_BUFFER,vbo);
      else if (data) vbo=buffer(gl.ARRAY_BUFFER,data);
      attributes.forEach(([size,type,stride,offset,divisor],loc)=>{
        gl.enableVertexAttribArray(loc);
        gl.vertexAttribPointer(loc,size,type,false,stride*step,offset+first*stride);
        if (divisor) gl.vertexAttribDivisor(loc,divisor);
      });
      return vao;
    }
    const vao=layout(0,1), parts=new Map();
    if (indices) buffer(gl.ELEMENT_ARRAY_BUFFER,indices);
    const bind=(cam,time=0,recorded=false)=>{
      gl.useProgram(program);
      gl.bindVertexArray(vao);
      if (uniforms.screen) gl.uniformMatrix4fv(uniforms.screen,false,cam.screen);
      if (uniforms.eye) gl.uniform3fv(uniforms.eye,cam.eye);
      if (uniforms.time) gl.uniform1f(uniforms.time,time);
      if (uniforms.memory) gl.uniform1f(uniforms.memory,recorded?1:0);
      if (uniforms.basis) gl.uniformMatrix3fv(uniforms.basis,false,cam.basis);
      if (uniforms.focal) gl.uniform1f(uniforms.focal,cam.focal*canvas.height/cam.height);
      if (uniforms.resolution) gl.uniform2f(uniforms.resolution,canvas.width,canvas.height);
      return uniforms;
    };
    // Start at a later instance, or take only every `step`th one, from the
    // same buffer. Follows a call to `bind`, which sets the program.
    bind.part=(first,step=1)=>{
      const key=first*16+step;
      if(!parts.has(key)) parts.set(key,layout(first,step));
      gl.bindVertexArray(parts.get(key));
    };
    return bind;
  };
  // Four contiguous slabs of the native irradiance and visibility field.
  // Unit 0 belongs to the current scene. Text lives on a separate plane.
  function lightMap(field) {
    const texture=owned(gl.createTexture(),gl.deleteTexture);
    function bind() {gl.bindTexture(gl.TEXTURE_3D,texture);}
    bind();
    for(const key of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T,gl.TEXTURE_WRAP_R])
      gl.texParameteri(gl.TEXTURE_3D,key,gl.CLAMP_TO_EDGE);
    for(const key of [gl.TEXTURE_MIN_FILTER,gl.TEXTURE_MAG_FILTER])
      gl.texParameteri(gl.TEXTURE_3D,key,gl.LINEAR);
    if(field?.byteLength!==48*28*56*4*8)throw Error('照明データの寸法が違います。');
    gl.texImage3D(gl.TEXTURE_3D,0,gl.RGBA16F,48,28,56*4,0,gl.RGBA,gl.HALF_FLOAT,new Uint16Array(field));
    return bind;
  }
  function begin() {
    target.begin(canvas.width,canvas.height,lens.ready(canvas.width,canvas.height));
    gl.viewport(0,0,canvas.width,canvas.height);
    gl.disable(gl.BLEND);
    // A camera-relative foreground (the folded paper) has its own
    // near/far planes. A disjoint range preserves both depth orders with
    // one clear and one multisample resolve for the entire view.
    gl.depthRange(.125,1);
    gl.depthMask(true);
    // Clearing the color too spares reading the last frame back in. The
    // fourth channel says how sharp the lens keeps a pixel: all of it, until
    // something far away is drawn there.
    gl.colorMask(true,true,true,true);
    gl.clearColor(0,0,0,1);
    gl.clear(gl.COLOR_BUFFER_BIT|gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.DEPTH_TEST);
    gl.depthFunc(gl.LEQUAL);
    distant(false);
  }
  // Only what lies in the distance writes its sharpness.
  function distant(on) {gl.colorMask(true,true,true,on);}
  // The sky stands at the far plane. Drawn after the solids it is worked
  // out only where it shows.
  function backdrop(sky,cam,time=0,recorded=false) {
    gl.depthMask(false);
    sky(cam,time,recorded);
    gl.drawArrays(gl.TRIANGLES,0,3);
    gl.depthMask(true);
  }
  function cutout(surface,solids) {
    if(target.samples>1) {
      gl.enable(gl.SAMPLE_ALPHA_TO_COVERAGE);
      try { surface(0); } finally { gl.disable(gl.SAMPLE_ALPHA_TO_COVERAGE); }
      solids();
      return;
    }
    // Without sample storage a fractional edge cannot write a fractional
    // depth. Finish every opaque occluder first. Blend the fringes against
    // that image with depth testing still enabled and depth writes off.
    surface(1);
    solids();
    translucent();
    try { surface(2); } finally {
      distant(false);
      gl.disable(gl.BLEND);
      gl.depthMask(true);
    }
  }
  // Glass and light in front of the distance are sharp where they cover it.
  // `far` ones share the softness of what they stand before.
  function translucent(additive=false,far=false) {
    gl.depthMask(false);
    gl.enable(gl.BLEND);
    distant(!far);
    gl.blendFuncSeparate(gl.SRC_ALPHA,additive?gl.ONE:gl.ONE_MINUS_SRC_ALPHA,gl.ONE,gl.ONE_MINUS_SRC_ALPHA);
  }
  const lens=photographicLens(gl,programs);
  function finish(foreground,ink=false,optics=null) {
    distant(true);
    if(foreground) {
      gl.disable(gl.BLEND);
      gl.depthMask(true);
      gl.depthRange(0,.125);
      foreground.paint(device);
    }
    gl.bindVertexArray(null);
    if(!lens.present(canvas.width,canvas.height,ink,optics,target.discard))target.finish();
    if (gl.isContextLost()) throw Error('GPU の接続が失われました。');
  }
  const device={gl,programs,lightMap,begin,backdrop,cutout,distant,translucent,finish,close,get samples(){return target.samples;},get closed(){return closed;},
    // A renderer on the CPU: it draws everything, only not in this detail.
    software:/swiftshader|llvmpipe|softpipe|software|basic render/i.test(rendererName(gl)),
    // Set by the stage: how much fine detail this device can afford, and how
    // to ask for another frame when something finished loading.
    share:1,invalidate(){},
    limit:Math.min(gl.getParameter(gl.MAX_RENDERBUFFER_SIZE),...gl.getParameter(gl.MAX_VIEWPORT_DIMS))};
  return device;
}
