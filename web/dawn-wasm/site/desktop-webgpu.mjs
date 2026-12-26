// WebGPU presentation device for DisplayOS's native brush atlas and grain records.
// All geometry, glyph rasterization, colors and instance order come from the Wasm guest.
// The guest records brushes in device pixels: a display with two device pixels per
// CSS pixel gets twice the geometry and glyphs rasterized at twice the size.
const uniforms = `
struct Frame {
  size: vec2f, time: f32, density: f32,
  head: vec4f, trail: vec4f, accent: vec4f,
}
@group(0) @binding(0) var<uniform> frame: Frame;
fn clip(p: vec2f) -> vec4f {
  return vec4f(p / frame.size * vec2f(2, -2) + vec2f(-1, 1), 0, 1);
}`;

const brushShader =
  uniforms +
  `
@group(0) @binding(1) var atlas: texture_2d<f32>;
struct Brush {
  @builtin(position) pos: vec4f,
  @location(0) @interpolate(flat) bounds: vec4f,
  @location(1) @interpolate(flat) shape: vec4f,
  @location(2) @interpolate(flat) params: vec4f,
  @location(3) @interpolate(flat) color: vec4f,
}
@vertex fn vertex(@builtin(vertex_index) v: u32, @location(0) bounds: vec4f,
  @location(1) shape: vec4f, @location(2) params: vec4f, @location(3) color: vec4f) -> Brush {
  let corner = vec2f(f32(v & 1u), f32(v >> 1u));
  if (params.x == 8) {
    let p = select(select(shape.xy, shape.zw, v == 1u), params.yz, v >= 2u);
    return Brush(clip(p), bounds, shape, vec4f(0), color);
  }
  return Brush(clip(bounds.xy + corner * bounds.zw), bounds, shape, params, color);
}
fn rounded(p: vec2f, rect: vec4f, radius: f32) -> f32 {
  let q = p - rect.xy;
  if (any(q < vec2f(0)) || any(q >= rect.zw)) { return 0; }
  let r = floor(clamp(radius, 0, min(rect.z, rect.w) * 0.5));
  let center = clamp(q, vec2f(r), rect.zw - r);
  if (any(center == q)) { return 255; }
  return floor(255 * clamp(r - distance(q, center) + 0.5, 0, 1));
}
@fragment fn fragment(b: Brush) -> @location(0) vec4f {
  let p = b.pos.xy;
  let s = b.shape;
  let param = b.params;
  var alpha = b.color.a;
  switch i32(param.x) {
    case 1: {
      var r = s;
      if (param.z == 1) { r.w += 2 * min(param.y, floor(r.z * 0.5)); }
      var cov = rounded(p, r, param.y);
      // An outline is one CSS pixel wide: param.w device pixels (0 means one).
      let line = max(param.w, 1);
      if (param.z == 2) { cov -= rounded(p, r + vec4f(line,line,-2*line,-2*line), max(0, param.y-line)); }
      alpha = floor(cov * alpha / 255);
    }
    case 2: {
      let d = select(p, floor(p), param.y == 1) - s.xy;
      var dist = length(d);
      if (param.y == 1) {
        let q = dot(d,d);
        if (q > 5) { discard; }
        if (q == 2) { dist = 1.4142; }
        if (q == 5) { dist = 2.2361; }
      }
      alpha = floor(alpha * clamp(s.z-dist+0.5, 0, 1));
    }
    case 3: {
      // The glow sways by rows of CSS pixels: param.w device rows each (0 means one).
      let row = floor(floor(p.y) / max(param.w, 1));
      let d = p - (s.xy + vec2f(param.y * sin(row*0.11+param.z), 0));
      let rr = s.z*s.z;
      let t = max(0, rr-dot(d,d));
      alpha = floor(t*t*(alpha/(rr*rr)));
    }
    case 4: {
      let d = s.zw-s.xy;
      let rel = p-s.xy;
      var u = 0.0;
      if (dot(d,d) > 0) { u = clamp(dot(rel,d)/dot(d,d),0,1); }
      alpha = floor(alpha*clamp(param.y*0.5-length(rel-d*u)+0.5,0,1));
    }
    case 5: {
      let d = distance(p,s.xy);
      alpha = floor(alpha*clamp(s.z+s.w*0.5-d+0.5,0,1)*clamp(d-s.z+s.w*0.5+0.5,0,1));
    }
    case 6: {
      alpha = floor(round(textureLoad(atlas, vec2i(s.xy+floor(p-b.bounds.xy)), 0).a*255)*alpha/255);
    }
    case 7: {
      var local = floor(p-b.bounds.xy);
      if (param.y != 0) { local.x = b.bounds.z-1-local.x; }
      return textureLoad(atlas, vec2i(s.xy+floor(local*s.zw/b.bounds.zw)), 0).bgra;
    }
    default: {}
  }
  let a = clamp(alpha,0,255)/255;
  return vec4f(b.color.rgb*(a/255), a);
}`;

// Grain paths are recorded in CSS pixels; the density places and sizes them
// on the device grid. At one device pixel per CSS pixel the small grains
// snap to whole pixels, exactly as the guest's reference kernel does.
const grainShader =
  uniforms +
  `
struct Grain {
  @builtin(position) pos: vec4f,
  @location(0) @interpolate(flat) center: vec2f,
  @location(1) @interpolate(flat) ink: vec4f,
  @location(2) @interpolate(flat) shape: vec2f,
}
@vertex fn vertex(@location(4) quad: vec4f, @location(0) path: vec4f,
  @location(1) curve: vec4f, @location(2) style: vec4f, @location(3) color: vec4f) -> Grain {
  let age = frame.time-curve.z;
  let part = clamp(age/0.62,0,1);
  var p = path.zw;
  var radius = 0.0; var strength = 0.0; var glow = 0.0;
  var rgb = frame.trail.rgb;
  if (part > 0 && part < 1) {
    let k = 1-exp2(-10*part);
    let trail = 2-quad.z;
    let e = max(0,k-trail*0.035);
    p = path.xy+e*(path.zw-path.xy)+curve.xy*(2*(1-e)*e);
    radius = 1.5-trail*0.35;
    strength = select(0.3,0.95,trail==0)*(0.4+0.6*k);
    rgb = select(frame.trail.rgb,frame.head.rgb,trail==0);
  } else if (part >= 1) {
    let flash = clamp(1-(age-0.62)/0.26,0,1);
    if (quad.z == 0) {
      radius = style.w+0.4*flash;
      strength = max(color.a,0.9*flash);
      rgb = floor(mix(color.rgb,frame.head.rgb,flash*0.8)*255)/255;
    } else if (quad.z == 1 && style.x < 0.12) {
      radius = 9; strength = max(0,flash-0.4)*0.7; glow = 1;
    }
  }
  if (frame.density == 1) {
    if (glow==0 && radius<=2) { p=floor(floor(p*64+0.5)/64)+0.5; }
  } else {
    // A settled dot stands on the middle of the CSS pixel the guest snapped it to.
    if (glow==0 && part>=1 && style.w<=2) { p=floor(floor(p*64+0.5)/64)+0.5; }
    p *= frame.density;
    radius *= frame.density;
  }
  return Grain(clip(p+quad.xy*(radius+1.5)),p,vec4f(rgb,strength),vec2f(radius,glow));
}
@fragment fn fragment(g: Grain) -> @location(0) vec4f {
  if (g.ink.a<=0.01) { discard; }
  let d=g.pos.xy-g.center;
  let squared=dot(d,d);
  var dist=sqrt(squared);
  let r=g.shape.x;
  if (r<=2 && squared==2) { dist=1.4142; }
  if (r<=2 && squared==5) { dist=2.2361; }
  var coverage=clamp(r-dist+0.5,0,1);
  if (g.shape.y!=0) { let t=max(0,1-squared/(r*r)); coverage=t*t; }
  var strength=g.ink.a*255;
  if (r>2) { strength=floor(strength); }
  return vec4f(g.ink.rgb, floor(coverage*strength)/255);
}`;

// A canvas texture lasts one presentation. Repaint it from the retained desktop
// on every presentation so an acquired texture never loses the other pixels.
// `view.scale` is how many canvas pixels one desktop texel covers: one for a
// desktop recorded as brushes, the density for a frame the guest painted itself.
const presentShader = `
struct View { scale: f32, a: f32, b: f32, c: f32 }
@group(0) @binding(0) var desktop: texture_2d<f32>;
@group(0) @binding(1) var<uniform> view: View;
@vertex fn vertex(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
  return vec4f(f32(v & 1u)*4-1, f32(v >> 1u)*4-1, 0, 1);
}
@fragment fn fragment(@builtin(position) p: vec4f) -> @location(0) vec4f {
  return textureLoad(desktop, vec2i(p.xy / view.scale), 0);
}`;

// The pointer is drawn over the presented desktop, so moving it neither
// asks the guest for pixels nor touches the retained desktop.
const cursorShader = `
struct Cursor { rect: vec4f, size: vec2f, pad: vec2f }
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var<uniform> cursor: Cursor;
@vertex fn vertex(@builtin(vertex_index) v: u32) -> @builtin(position) vec4f {
  let corner = vec2f(f32(v & 1u), f32(v >> 1u));
  let p = cursor.rect.xy + corner * cursor.rect.zw;
  return vec4f(p / cursor.size * vec2f(2, -2) + vec2f(-1, 1), 0, 1);
}
@fragment fn fragment(@builtin(position) p: vec4f) -> @location(0) vec4f {
  return textureLoad(image, vec2i(p.xy - cursor.rect.xy), 0);
}`;

export async function webgpuDesktop(canvas, presented, lost) {
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) return null;
  const device = await adapter.requestDevice();
  const format = navigator.gpu.getPreferredCanvasFormat();
  const instance = {
    arrayStride: 64,
    stepMode: 'instance',
    attributes: [0, 1, 2, 3].map((i) => ({ shaderLocation: i, offset: i * 16, format: 'float32x4' }))
  };
  const quad = { arrayStride: 16, attributes: [{ shaderLocation: 4, offset: 0, format: 'float32x4' }] };
  const blend = (srcFactor) => ({
    color: { srcFactor, dstFactor: 'one-minus-src-alpha' },
    alpha: { srcFactor: 'one', dstFactor: 'one-minus-src-alpha' }
  });
  function pipeline(code, buffers, topology, targetFormat, blending) {
    const module = device.createShaderModule({ code });
    return device.createRenderPipelineAsync({
      layout: 'auto',
      vertex: { module, entryPoint: 'vertex', buffers },
      primitive: { topology },
      fragment: { module, entryPoint: 'fragment', targets: [{ format: targetFormat, blend: blending }] }
    });
  }
  let context, brushes, grains, screen, arrow;
  try {
    [brushes, grains, screen, arrow] = await Promise.all([
      pipeline(brushShader, [instance], 'triangle-strip', 'rgba8unorm', blend('one')),
      pipeline(grainShader, [quad, instance], 'triangle-list', format, blend('src-alpha')),
      pipeline(presentShader, [], 'triangle-list', format),
      pipeline(cursorShader, [], 'triangle-strip', format, blend('one'))
    ]);
    context = canvas.getContext('webgpu');
    if (!context) throw Error('WebGPU canvas unavailable');
    context.configure({ device, format, alphaMode: 'opaque' });
  } catch (e) {
    device.destroy();
    throw e;
  }

  let surface, atlas, brushGroup, screenGroup, brushBuffer, grainBuffer;
  let last,
    pointer,
    playing = false,
    animation = 0,
    start = 0,
    disposed = false,
    density = 0,
    atlasSerial = 0;
  // One texture for each pointer shape handed over; the page switches
  // between them as the pointer touches other parts.
  const cursorImages = new Map();
  let cursorGroup,
    cursorAt = null,
    cursorSize = 0,
    cursorHot = [0, 0];
  const values = new Float32Array(16);
  values[3] = 1;
  const uniform = device.createBuffer({
    size: 64,
    usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST
  });
  const uniformOf = (floats) => {
    const buffer = device.createBuffer({
      size: floats.byteLength,
      usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST
    });
    device.queue.writeBuffer(buffer, 0, floats);
    return buffer;
  };
  const viewValues = new Float32Array([1, 0, 0, 0]),
    viewUniform = uniformOf(viewValues);
  const cursorValues = new Float32Array(8),
    cursorUniform = uniformOf(cursorValues);
  const unscaled = uniformOf(new Float32Array([1, 0, 0, 0]));
  const group = (pipe, resources) =>
    device.createBindGroup({
      layout: pipe.getBindGroupLayout(0),
      entries: resources.map((resource, binding) => ({ binding, resource }))
    });
  const grainGroup = group(grains, [{ buffer: uniform }]);
  function texture(width, height, render) {
    return device.createTexture({
      size: [width, height],
      format: 'rgba8unorm',
      usage:
        GPUTextureUsage.TEXTURE_BINDING |
        GPUTextureUsage.COPY_DST |
        (render ? GPUTextureUsage.RENDER_ATTACHMENT : 0)
    });
  }
  function vertexBuffer(previous, bytes) {
    if (!previous || previous.size < bytes.byteLength) {
      previous?.destroy();
      previous = device.createBuffer({
        size: bytes.byteLength,
        usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST
      });
    }
    device.queue.writeBuffer(previous, 0, bytes);
    return previous;
  }
  const write = (to, pixels, x, y, w, h, stride = w) =>
    device.queue.writeTexture({ texture: to, origin: [x, y] }, pixels, { bytesPerRow: stride * 4 }, [
      w,
      h
    ]);
  function pass(encoder, view) {
    return encoder.beginRenderPass({
      colorAttachments: [{ view, loadOp: 'clear', clearValue: [0, 0, 0, 1], storeOp: 'store' }]
    });
  }
  function screenPass(encoder, destination, image) {
    const draw = pass(encoder, destination.getCurrentTexture().createView());
    draw.setPipeline(screen);
    draw.setBindGroup(0, image);
    draw.draw(3);
    return draw;
  }
  // Present accepted Wayland pixels using the same pipeline, device and
  // preferred swap format. The resulting bitmap survives a hidden window.
  function windowFrames() {
    const target = new OffscreenCanvas(1, 1),
      ctx = target.getContext('webgpu');
    if (!ctx) throw Error('WebGPU offscreen presentation unavailable');
    ctx.configure({ device, format, alphaMode: 'opaque' });
    let rgba, image;
    return {
      lost: device.lost,
      bitmap(pixels, w, h) {
        if (!rgba || w !== rgba.width || h !== rgba.height) {
          rgba?.destroy();
          target.width = w;
          target.height = h;
          rgba = texture(w, h, false);
          image = group(screen, [rgba.createView(), { buffer: unscaled }]);
        }
        write(rgba, pixels, 0, 0, w, h);
        const encoder = device.createCommandEncoder();
        screenPass(encoder, ctx, image).end();
        device.queue.submit([encoder.finish()]);
        return target.transferToImageBitmap();
      },
      close() {
        rgba?.destroy();
        ctx.unconfigure();
      }
    };
  }
  function present(seconds) {
    const encoder = device.createCommandEncoder();
    const draw = screenPass(encoder, context, screenGroup);
    if (seconds !== undefined) {
      values[2] = seconds;
      device.queue.writeBuffer(uniform, 0, values);
      draw.setPipeline(grains);
      draw.setBindGroup(0, grainGroup);
      draw.setVertexBuffer(0, grainBuffer, 0, 288);
      draw.setVertexBuffer(1, grainBuffer, 288);
      draw.draw(18, grainCount);
    }
    if (cursorAt && cursorGroup) {
      cursorValues.set([
        cursorAt[0] * density - cursorHot[0],
        cursorAt[1] * density - cursorHot[1],
        cursorSize,
        cursorSize,
        canvas.width,
        canvas.height
      ]);
      device.queue.writeBuffer(cursorUniform, 0, cursorValues);
      draw.setPipeline(arrow);
      draw.setBindGroup(0, cursorGroup);
      draw.draw(4);
    }
    draw.end();
    device.queue.submit([encoder.finish()]);
  }
  // The guest keeps one atlas across frames and hands over the rows it has
  // added since the frame this device last took (`atlasSerial`), or every
  // row when this device has not seen that frame.
  function loadAtlas(ink) {
    const { atlasWidth, atlasHeight } = ink;
    if (!atlas || atlas.width !== atlasWidth || atlas.height !== atlasHeight) {
      atlas?.destroy();
      atlas = texture(atlasWidth, atlasHeight, false);
      brushGroup = group(brushes, [{ buffer: uniform }, atlas.createView()]);
    }
    const rows = ink.atlas;
    if (rows?.pixels.length)
      write(atlas, rows.pixels, 0, rows.y, atlasWidth, rows.pixels.length / (4 * atlasWidth));
    if (ink.serial) atlasSerial = ink.serial;
  }
  function paintInk(ink) {
    brushBuffer = vertexBuffer(brushBuffer, ink.records);
    const encoder = device.createCommandEncoder(),
      draw = pass(encoder, surface.createView());
    draw.setPipeline(brushes);
    draw.setBindGroup(0, brushGroup);
    draw.setVertexBuffer(0, brushBuffer);
    draw.draw(4, ink.records.byteLength / 64);
    draw.end();
    device.queue.submit([encoder.finish()]);
  }
  function putPointer(p) {
    const w = Math.min(16, surface.width - p.x),
      h = Math.min(16, surface.height - p.y);
    if (w > 0 && h > 0) write(surface, p.pixels, p.x, p.y, w, h, 16);
  }
  // The retained desktop is as large as what the guest handed over: device
  // pixels for brushes, CSS pixels for a frame it painted itself.
  function retain(width, height) {
    if (surface && surface.width === width && surface.height === height) return;
    surface?.destroy();
    surface = texture(width, height, true);
    screenGroup = group(screen, [surface.createView(), { buffer: viewUniform }]);
    viewValues[0] = canvas.width / width;
    device.queue.writeBuffer(viewUniform, 0, viewValues);
  }
  function paint(frame, width, height) {
    if (frame.ink) {
      retain(canvas.width, canvas.height);
      paintInk(frame.ink);
    } else {
      retain(width, height);
      write(surface, frame.pixels ?? frame.base, 0, 0, width, height);
      if (pointer && !cursorGroup) putPointer(pointer);
    }
  }
  function settled() {
    if (!last || disposed) return;
    paint(last, last.width, last.height);
    present();
  }
  function stop() {
    if (!playing) return;
    playing = false;
    cancelAnimationFrame(animation);
    settled();
  }
  function tick(now) {
    if (!playing || disposed) return;
    const t = (now - start) / 1000;
    if (t >= 1.6) stop();
    else {
      present(t);
      animation = requestAnimationFrame(tick);
    }
    presented();
  }
  let grainCount = 0;
  function show(reply) {
    if (disposed) return;
    const { width, height } = reply,
      scale = reply.density ?? 1;
    // The first frame sizes the canvas and tells the shaders, even when the
    // canvas already has that size.
    if (canvas.width !== width * scale || canvas.height !== height * scale || density !== scale) {
      playing = false;
      cancelAnimationFrame(animation);
      canvas.width = width * scale;
      canvas.height = height * scale;
      density = scale;
      surface?.destroy();
      surface = null;
      values.set([canvas.width, canvas.height]);
      values[3] = density;
      device.queue.writeBuffer(uniform, 0, values);
    }
    // The ground of a scene was recorded before the settled frame.
    if (reply.scene?.ink) loadAtlas(reply.scene.ink);
    if (reply.ink) loadAtlas(reply.ink);
    last = reply;
    pointer = reply.cursor;
    if (reply.scene) {
      const { records, palette } = reply.scene;
      paint(reply.scene, width, height);
      grainBuffer = vertexBuffer(grainBuffer, records);
      grainCount = (records.byteLength - 288) / 64;
      for (let i = 0; i < 3; i++) values.set(palette.subarray(i * 3, i * 3 + 3), 4 + i * 4);
      playing = true;
      start = performance.now();
      cancelAnimationFrame(animation);
      tick(start);
    } else if (!playing) settled();
  }
  function patch(p) {
    if (!surface || disposed) return;
    pointer = p.visible === false ? null : p;
    if (!playing) {
      putPointer(p);
      present();
    }
  }
  // `image` is a square of premultiplied RGBA, `size` pixels a side, that
  // points with its pixel `hot`.
  function setCursorImage(image) {
    if (disposed) return;
    let made = cursorImages.get(image);
    if (!made) {
      const pixels = texture(image.size, image.size, false);
      write(pixels, image.pixels, 0, 0, image.size, image.size);
      made = group(arrow, [pixels.createView(), { buffer: cursorUniform }]);
      cursorImages.set(image, made);
    }
    cursorGroup = made;
    cursorSize = image.size;
    cursorHot = image.hot ?? [0, 0];
    if (surface && cursorAt && !playing) present();
  }
  function cursor(at) {
    if (disposed || (at?.[0] === cursorAt?.[0] && at?.[1] === cursorAt?.[1])) return;
    cursorAt = at;
    if (surface && !playing) present();
  }
  function fail(reason) {
    if (disposed) return;
    disposed = true;
    cancelAnimationFrame(animation);
    context.unconfigure();
    device.destroy();
    lost(reason);
  }
  device.lost.then(() => fail('webgpu_device_lost'));
  device.addEventListener('uncapturederror', () => fail('webgpu_render_error'));
  canvas.dataset.renderer = 'webgpu';
  canvas.dataset.rendererReason = 'webgpu_device';
  return {
    motion: true,
    overlay: true,
    limit: device.limits.maxTextureDimension2D,
    get atlasSerial() {
      return atlasSerial;
    },
    windowFrames,
    show,
    patch,
    cursor,
    setCursorImage,
    stop
  };
}
