// The multisampled target of the world. A context that already has samples
// of its own needs no extra storage.
export function sceneTarget(gl) {
  let width=0,height=0,wide=false,fb,color,depth,count=0;
  function release() {
    if(fb) gl.deleteFramebuffer(fb);
    if(color) gl.deleteRenderbuffer(color);
    if(depth) gl.deleteRenderbuffer(depth);
    fb=color=depth=null;
  }
  function resize(w,h,fourth) {
    release();
    width=w;height=h;wide=fourth;
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);
    count=gl.getParameter(gl.SAMPLES);
    if(count>=2||!w||!h)return;
    const available=format=>gl.getInternalformatParameter(gl.RENDERBUFFER,format,gl.SAMPLES);
    const format=wide||gl.getParameter(gl.ALPHA_BITS)?gl.RGBA8:gl.RGB8;
    const colors=available(format),depths=available(gl.DEPTH_COMPONENT24);
    // A failed upload must not be hidden by a subsequent allocation check.
    if(gl.getError()!==gl.NO_ERROR)throw Error('描画データを準備できません。');
    for(const n of [4,2]) {
      if(!colors?.includes(n)||!depths?.includes(n))continue;
      let complete=false;
      try {
        fb=gl.createFramebuffer();
        color=gl.createRenderbuffer();
        depth=gl.createRenderbuffer();
        if(fb&&color&&depth) {
          gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
          for(const [buffer,type,point] of [
            [color,format,gl.COLOR_ATTACHMENT0],[depth,gl.DEPTH_COMPONENT24,gl.DEPTH_ATTACHMENT]]) {
            gl.bindRenderbuffer(gl.RENDERBUFFER,buffer);
            gl.renderbufferStorageMultisample(gl.RENDERBUFFER,n,type,w,h);
            gl.framebufferRenderbuffer(gl.FRAMEBUFFER,point,gl.RENDERBUFFER,buffer);
          }
          complete=gl.checkFramebufferStatus(gl.FRAMEBUFFER)===gl.FRAMEBUFFER_COMPLETE;
        }
        const err=gl.getError();
        complete=complete&&err===gl.NO_ERROR;
        if(err!==gl.NO_ERROR&&err!==gl.OUT_OF_MEMORY)throw Error('マルチサンプル描画面を初期化できません。');
      } finally {
        gl.bindRenderbuffer(gl.RENDERBUFFER,null);
        gl.bindFramebuffer(gl.FRAMEBUFFER,null);
        if(!complete)release();
      }
      if(complete){count=n;return;}
    }
    // Use the original framebuffer with analytic coverage if memory is tight.
  }
  // `fourth` asks for a fourth channel. Without it the samples have the
  // format of the canvas, so that they can be resolved straight into it.
  function begin(w,h,fourth=false) {
    if(width!==w||height!==h||wide!==fourth)resize(w,h,fourth);
    if(fb)gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
  }
  function finish() {
    if(!fb)return;
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER,null);
    gl.blitFramebuffer(0,0,width,height,0,0,width,height,gl.COLOR_BUFFER_BIT,gl.NEAREST);
    gl.bindFramebuffer(gl.FRAMEBUFFER,null);
  }
  // Once resolved, the samples and their depth need not reach memory.
  function discard() {
    if(fb)gl.invalidateFramebuffer?.(gl.READ_FRAMEBUFFER,[gl.COLOR_ATTACHMENT0,gl.DEPTH_ATTACHMENT]);
  }
  return {begin,finish,discard,close:release,get samples(){return count;}};
}
