import {shellBrushRenderer} from './desktop-brushes.mjs';
// The native and browser renderers consume the same 64-byte Grain attributes.
// The six vertices of each sprite and its ordinal are at the head of the buffer.
const particleVertex = `#version 300 es
precision highp float;
layout(location=0) in vec4 quad;
layout(location=1) in vec4 path;
layout(location=2) in vec4 curve;
layout(location=3) in vec4 style;
layout(location=4) in vec4 color;
uniform vec3 palette[3];
uniform float time;
uniform float density;
uniform vec2 viewport;
flat out vec2 center;
flat out vec4 ink;
flat out vec3 shape;
void main() {
  float age=time-curve.z;
  float part=clamp(age/.62,0.,1.);
  vec2 pos=path.zw;
  float radius=0., strength=0., glow=0.;
  vec3 rgb=palette[1];
  if (part>0. && part<1.) {
    float k=1.-exp2(-10.*part);
    float trail=2.-quad.z;
    float e=max(0.,k-trail*.035);
    pos=path.xy+e*(path.zw-path.xy)+curve.xy*(2.*(1.-e)*e);
    radius=1.5-trail*.35;
    strength=(trail==0.?.95:.3)*(.4+.6*k);
    rgb=trail==0.?palette[0]:palette[1];
  } else if (part>=1.) {
    float flash=clamp(1.-(age-.62)/.26,0.,1.);
    if (quad.z==0.) {
      radius=style.w+.4*flash;
      strength=max(color.a,.9*flash);
      rgb=floor(mix(color.rgb,palette[0],flash*.8)*255.)/255.;
    } else if (quad.z==1. && style.x<.12) {
      radius=9.; strength=max(0.,flash-.4)*.7;glow=1.;
    }
  }
  // Paths are in CSS pixels. A settled dot stands on the middle of the
  // pixel the guest snapped it to; a denser display shows it finer there.
  if(density==1.) {
    if(glow==0. && radius<=2.) pos=floor(floor(pos*64.+.5)/64.)+.5;
  } else {
    if(glow==0. && part>=1. && style.w<=2.) pos=floor(floor(pos*64.+.5)/64.)+.5;
    pos*=density; radius*=density;
  }
  center=pos;
  ink=vec4(rgb,strength);
  shape=vec3(radius,glow,viewport.y);
  vec2 p=(pos+quad.xy*(radius+1.5))/viewport;
  gl_Position=vec4(2.*p.x-1.,1.-2.*p.y,0.,1.);
}`;
const particleFragment = `#version 300 es
precision highp float;
flat in vec2 center;
flat in vec4 ink;
flat in vec3 shape;
out vec4 pixel;
void main(){
  if(ink.a<=.01) discard;
  vec2 d=vec2(gl_FragCoord.x,shape.z-gl_FragCoord.y)-center;
  float squared=dot(d,d);
  float distance=sqrt(squared);
  if(shape.x<=2.) {
    if(squared==2.) distance=1.4142;
    if(squared==5.) distance=2.2361;
  }
  float coverage=shape.y==0.?clamp(shape.x-distance+.5,0.,1.):pow(max(0.,1.-squared/(shape.x*shape.x)),2.);
  float strength=ink.a*255.;
  if(shape.x>2.) strength=floor(strength);
  float a=floor(coverage*strength)/255.;
  pixel=vec4(ink.rgb,a);
}`;

function link(gl,vertex,fragment) {
  const program=gl.createProgram();
  if(!program) throw Error('WebGL2 program allocation failed');
  try {
    for (const [kind,text] of [[gl.VERTEX_SHADER,vertex],[gl.FRAGMENT_SHADER,fragment]]) {
      const shader=gl.createShader(kind);
      gl.shaderSource(shader,text);gl.compileShader(shader);
      const compiled=gl.getShaderParameter(shader,gl.COMPILE_STATUS);
      if(compiled) gl.attachShader(program,shader);
      const log=compiled?'':gl.getShaderInfoLog(shader);
      gl.deleteShader(shader);
      if(!compiled) throw Error(log);
    }
    gl.linkProgram(program);
    if(!gl.getProgramParameter(program,gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
    return program;
  } catch (error) {gl.deleteProgram(program);throw error;}
}

export function desktopPresenter(canvas, presented, cpuSample, releaseCpu, cpuOnly=false) {
  const gl=!cpuOnly && canvas.getContext('webgl2',{alpha:false,antialias:false,preserveDrawingBuffer:true});
  if(!gl) {
    const ctx=canvas.getContext('2d',{alpha:false});
    if (!ctx) throw Error('デスクトップの描画面を開けません。');
    canvas.dataset.renderer='cpu';
    canvas.dataset.rendererReason='webgl2_unavailable';
    const put=(pixels,x,y,w,h)=>ctx.putImageData(new ImageData(pixels,w,h),x,y);
    let generation=0,request=0,last=null,pointer=null,playing=false;
    const settled=()=>{if(last){put(last.pixels,0,0,canvas.width,canvas.height);if(pointer)put(pointer.pixels,pointer.x,pointer.y,16,16);}};
    const stop=()=>{if(!playing)return;playing=false;generation++;cancelAnimationFrame(request);releaseCpu?.();settled();};
    const show=reply=>{
      if (reply.width && (canvas.width!==reply.width || canvas.height!==reply.height)) {
        stop(); canvas.width=reply.width; canvas.height=reply.height;
      }
      last=reply;pointer=reply.cursor;
      if(!reply.cpuMotion){if(!playing)settled();return;}
      const owner=++generation,start=performance.now();playing=true;
      async function tick(now){
        if(owner!==generation)return;
        const t=(now-start)*.001;
        if(t>=1.6){stop();return;}
        try{const pixels=await cpuSample(t);
          if(owner!==generation)return;
          put(pixels,0,0,canvas.width,canvas.height);presented();request=requestAnimationFrame(tick);
        }catch{if(owner===generation)stop();}
      }
      request=requestAnimationFrame(tick);
    };
    canvas.addEventListener('pointerdown',stop);canvas.addEventListener('keydown',stop);
    // Without a GPU the guest paints in CSS pixels and patches its pointer in.
    return {motion:false,overlay:false,limit:0,atlasSerial:0,show,patch:p=>{pointer=p.visible===false?null:p;if(!playing)put(p.pixels,p.x,p.y,16,16);},cursor(){},setCursorImage(){},stop};
  }
  // The pointer is a small image drawn over the presented desktop.
  const arrowVertex=`#version 300 es
precision highp float;
uniform vec4 rect;
uniform vec2 viewport;
void main(){
  vec2 corner=vec2(float(gl_VertexID&1),float(gl_VertexID>>1));
  vec2 p=(rect.xy+corner*rect.zw)/viewport;
  gl_Position=vec4(2.*p.x-1.,1.-2.*p.y,0.,1.);
}`;
  const arrowFragment=`#version 300 es
precision highp float;
uniform highp sampler2D image;
uniform vec4 rect;
uniform vec2 viewport;
out vec4 pixel;
void main(){
  pixel=texelFetch(image,ivec2(gl_FragCoord.x-rect.x,viewport.y-gl_FragCoord.y-rect.y),0);
}`;
  let texture,frame,program,vao,instances,start=0,request=0,last=null,active=null,latestPointer=null;
  let arrow,arrowImage,arrowVao,cursorAt=null,cursorSize=0,cursorHot=[0,0],cursorPixels=null;
  // One texture for each pointer shape handed over, until the context is lost.
  let arrowImages=new Map();
  let particleUniforms, arrowUniforms;
  // The canvas is `density` device pixels to each CSS pixel. The retained
  // texture is as large as what the guest handed over: device pixels for
  // brushes, CSS pixels for a frame it painted itself.
  let width=canvas.width,height=canvas.height,density=1,held=[0,0],atlasSerial=0;
  const sizeTexture=(w,h)=>{
    if(texture && held[0]===w && held[1]===h) return;
    if(texture) gl.deleteTexture(texture);
    held=[w,h];
    texture=gl.createTexture();
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D,texture);
    gl.texStorage2D(gl.TEXTURE_2D,1,gl.RGBA8,w,h);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,frame);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,frame);
    gl.framebufferTexture2D(gl.DRAW_FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,texture,0);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
  };
  const setup=()=>{
    frame=gl.createFramebuffer(); texture=null; sizeTexture(width,height);
    program=link(gl,particleVertex,particleFragment);vao=gl.createVertexArray();instances=gl.createBuffer();
    gl.bindVertexArray(vao);gl.bindBuffer(gl.ARRAY_BUFFER,instances);
    for(let i=0;i<5;i++){
      gl.enableVertexAttribArray(i);
      gl.vertexAttribPointer(i,4,gl.FLOAT,false,i?64:16,i?288+(i-1)*16:0);
      gl.vertexAttribDivisor(i,i?1:0);
    }
    arrow=link(gl,arrowVertex,arrowFragment);arrowVao=gl.createVertexArray();arrowImage=null;arrowImages=new Map();
    particleUniforms={
      time:gl.getUniformLocation(program,'time'), palette:gl.getUniformLocation(program,'palette[0]'),
      viewport:gl.getUniformLocation(program,'viewport'), density:gl.getUniformLocation(program,'density')
    };
    arrowUniforms={rect:gl.getUniformLocation(arrow,'rect'),viewport:gl.getUniformLocation(arrow,'viewport')};
    gl.useProgram(arrow);gl.uniform1i(gl.getUniformLocation(arrow,'image'),0);
    if(cursorPixels) setCursorImage(cursorPixels);
    gl.disable(gl.DITHER);
  };
  const upload=(pixels,x,y,w,h)=>{
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D,texture);
    gl.texSubImage2D(gl.TEXTURE_2D,0,x,y,w,h,gl.RGBA,gl.UNSIGNED_BYTE,pixels);
  };
  // Copy the retained desktop to the canvas, enlarging a frame the guest
  // painted in CSS pixels, then draw what lies over it.
  const blit=()=>{
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER,frame);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
    gl.blitFramebuffer(0,0,held[0],held[1],0,height,width,0,gl.COLOR_BUFFER_BIT,gl.NEAREST);
  };
  const drawCursor=()=>{
    if(!cursorAt || !arrowImage) return;
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);gl.viewport(0,0,width,height);
    gl.useProgram(arrow);gl.bindVertexArray(arrowVao);
    gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D,arrowImage);
    gl.uniform4f(arrowUniforms.rect,cursorAt[0]*density-cursorHot[0],cursorAt[1]*density-cursorHot[1],cursorSize,cursorSize);
    gl.uniform2f(arrowUniforms.viewport,width,height);
    gl.enable(gl.BLEND);gl.blendFunc(gl.ONE,gl.ONE_MINUS_SRC_ALPHA);
    gl.drawArrays(gl.TRIANGLE_STRIP,0,4);
    gl.disable(gl.BLEND);
  };
  const present=()=>{blit();drawCursor();};
  // `image` is a square of premultiplied RGBA, `size` pixels a side, that
  // points with its pixel `hot`.
  function setCursorImage(image){
    cursorPixels=image;
    if(gl.isContextLost()) return;
    cursorSize=image.size;cursorHot=image.hot??[0,0];
    arrowImage=arrowImages.get(image);
    if(!arrowImage){
      arrowImage=gl.createTexture();
      gl.activeTexture(gl.TEXTURE0);gl.bindTexture(gl.TEXTURE_2D,arrowImage);
      gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA8,image.size,image.size,0,gl.RGBA,gl.UNSIGNED_BYTE,image.pixels);
      gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
      gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);
      arrowImages.set(image,arrowImage);
    }
    if(!active && last && cursorAt) present();
  }
  const cursor=at=>{
    if(at?.[0]===cursorAt?.[0] && at?.[1]===cursorAt?.[1]) return;
    cursorAt=at;
    if(!active && last && !gl.isContextLost()) present();
  };
  const patch=p=>{
    latestPointer=p.visible===false?null:p;
    const w=Math.min(held[0]-p.x,16),h=Math.min(held[1]-p.y,16);
    if(!active&&!gl.isContextLost() && w>0 && h>0) {
      gl.pixelStorei(gl.UNPACK_ROW_LENGTH,16); upload(p.pixels,p.x,p.y,w,h);
      gl.pixelStorei(gl.UNPACK_ROW_LENGTH,0); present();
    }
  };
  let brushes;
  const paint=scene=>{
    if(scene.ink){
      sizeTexture(width,height);
      brushes.draw(frame,scene.ink,width,height);
    }else{
      // A frame without a size of its own fills the canvas.
      const w=last.width||width,h=last.height||height;
      sizeTexture(w,h);
      upload(scene.pixels??scene.base,0,0,w,h);
      if(latestPointer && !arrowImage){
        const p=latestPointer,w=Math.min(held[0]-p.x,16),h=Math.min(held[1]-p.y,16);
        if(w>0 && h>0){gl.pixelStorei(gl.UNPACK_ROW_LENGTH,16);upload(p.pixels,p.x,p.y,w,h);gl.pixelStorei(gl.UNPACK_ROW_LENGTH,0);}
      }
    }
  };
  const settled=()=>{
    if(!last || gl.isContextLost()) return;
    paint(last);
    present();
  };
  const stop=()=>{if(!active)return;cancelAnimationFrame(request);request=0;active=null;settled();};
  const tick=now=>{
    request=0;
    if(!active || gl.isContextLost())return;
    const t=(now-start)*.001;
    if(t>=1.6){stop();presented();return;}
    blit();gl.viewport(0,0,width,height);gl.bindVertexArray(vao);gl.useProgram(program);gl.enable(gl.BLEND);
    gl.blendFuncSeparate(gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA,gl.ONE,gl.ONE_MINUS_SRC_ALPHA);
    gl.uniform1f(particleUniforms.time,t);
    gl.drawArraysInstanced(gl.TRIANGLES,0,18,(active.records.byteLength-288)/64);
    gl.disable(gl.BLEND);drawCursor();presented();request=requestAnimationFrame(tick);
  };
  const show=reply=>{
    const scale=reply.density??1;
    if (reply.width && (width!==reply.width*scale || height!==reply.height*scale || density!==scale)) {
      active=null; cancelAnimationFrame(request);
      canvas.width=width=reply.width*scale; canvas.height=height=reply.height*scale; density=scale;
    }
    last=reply;latestPointer=reply.cursor;
    if(gl.isContextLost())return;
    // The ground of a scene was recorded before the settled frame.
    for(const ink of [reply.scene?.ink,reply.ink]) if(ink){
      brushes??=shellBrushRenderer(gl,width,height);
      brushes.load(ink);
      if(ink.serial) atlasSerial=ink.serial;
    }
    if(reply.scene && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
      active=reply.scene;start=performance.now();
      paint(active);
      gl.bindBuffer(gl.ARRAY_BUFFER,instances);gl.bufferData(gl.ARRAY_BUFFER,active.records,gl.STATIC_DRAW);
      gl.useProgram(program);gl.uniform3fv(particleUniforms.palette,active.palette);
      gl.uniform2f(particleUniforms.viewport,width,height);
      gl.uniform1f(particleUniforms.density,density);
      cancelAnimationFrame(request);request=requestAnimationFrame(tick);
    } else if(!active) settled();
  };
  setup();canvas.dataset.renderer='webgl2';canvas.dataset.rendererReason='webgl2_context';
  canvas.addEventListener('webglcontextlost',e=>{e.preventDefault();cancelAnimationFrame(request);active=null;});
  // A restored context has no atlas: the next frame brings every row.
  canvas.addEventListener('webglcontextrestored',()=>{brushes=undefined;atlasSerial=0;setup();if(!last?.ink)settled();});
  canvas.addEventListener('pointerdown',stop);canvas.addEventListener('keydown',stop);
  return {motion:true,overlay:true,limit:gl.getParameter(gl.MAX_TEXTURE_SIZE),
    get atlasSerial(){return atlasSerial;},show,patch,cursor,setCursorImage,stop};
}
