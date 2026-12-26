// DisplayOS has accepted the shared-memory frame before it reaches this device.
export function presenter(canvas, windowFrames) {
  let backend, frames, last;
  function fallback() {
    if (frames) {
      // Input belongs to the parent so a lost device can replace its canvas.
      frames.close();
      const fresh = canvas.cloneNode(false);
      canvas.replaceWith(fresh);
      canvas = fresh;
      frames = null;
    }
    backend = compatPresenter(canvas);
  }
  if (windowFrames) {
    try {
      frames = windowFrames();
      const output = canvas.getContext('bitmaprenderer');
      if (!output) throw Error('Bitmap presentation unavailable');
      backend = ({ width, height, rgba }) =>
        output.transferFromImageBitmap(frames.bitmap(rgba, width, height));
      frames.lost.then(() => {
        if (frames) {
          fallback();
          if (last) backend(last);
        }
      });
    } catch {
      fallback();
    }
  } else fallback();
  return (data) => {
    const { width, height, rgba } = data;
    if (
      !Number.isInteger(width) ||
      width <= 0 ||
      !Number.isInteger(height) ||
      height <= 0 ||
      width * height * 4 !== rgba.length ||
      rgba.length > 4194304
    )
      throw Error('Wayland の画面サイズが不正です。');
    canvas.setAttribute('aria-label', data.title || 'Wayland ウィンドウ');
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
    try {
      backend(data);
    } catch (error) {
      if (!frames) throw error;
      fallback();
      backend(data);
    }
    if (frames) canvas.dataset.renderer = 'webgpu';
    if (data.inputToken) canvas.dataset.inputToken = String(data.inputToken);
    else delete canvas.dataset.inputToken;
    last = data;
  };
}

function compatPresenter(canvas) {
  const gl = canvas.getContext('webgl2', {
    alpha: false,
    antialias: false,
    preserveDrawingBuffer: true
  });
  const ctx = gl ? null : canvas.getContext('2d');
  let texture, frame, last, textureWidth, textureHeight;
  function init() {
    textureWidth = textureHeight = 0;
    texture = gl.createTexture();
    frame = gl.createFramebuffer();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, frame);
    gl.framebufferTexture2D(gl.READ_FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
  }
  function show(data) {
    const { width, height, rgba } = data;
    if (gl) {
      if (gl.isContextLost()) throw Error('GPU 描画を中断しました。');
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.bindFramebuffer(gl.READ_FRAMEBUFFER, frame);
      if (width !== textureWidth || height !== textureHeight) {
        textureWidth = textureHeight = 0;
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, rgba);
        if (gl.checkFramebufferStatus(gl.READ_FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE)
          throw Error('GPU の描画面を確保できません。');
      } else {
        gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, rgba);
      }
      gl.blitFramebuffer(0, 0, width, height, 0, height, width, 0, gl.COLOR_BUFFER_BIT, gl.NEAREST);
      if (gl.getError() !== gl.NO_ERROR) {
        textureWidth = textureHeight = 0;
        throw Error('GPU に画面を転送できません。');
      }
      textureWidth = width;
      textureHeight = height;
    } else {
      if (!ctx) throw Error('画面を開けません。');
      ctx.putImageData(new ImageData(rgba, width, height), 0, 0);
    }
    last = data;
    canvas.dataset.renderer = gl ? 'webgl2' : '2d';
  }
  if (gl) {
    init();
    canvas.addEventListener('webglcontextlost', (e) => e.preventDefault());
    canvas.addEventListener('webglcontextrestored', () => {
      init();
      if (last) show(last);
    });
  }
  return show;
}
