import { webgpuDesktop } from './desktop-webgpu.mjs';
import { desktopPresenter } from './desktop-gpu.mjs';
import { desktopScale, uhdPixels } from './spatial/viewport.mjs';

// The viewport owns input. The canvas can be replaced on device loss, since
// a canvas that acquired one context type cannot acquire a different one.
// `redraw` asks the page for a whole frame: the device shows nothing, or
// nothing current, until it gets one.
export async function openDesktopDevice(canvas, presented, sample, release, redraw) {
  let backend, image;
  function freshCanvas() {
    const fresh = canvas.cloneNode(false);
    canvas.replaceWith(fresh);
    canvas = fresh;
  }
  function fallback(reason) {
    try {
      backend = desktopPresenter(canvas, presented, sample, release);
    } catch {
      freshCanvas();
      backend = desktopPresenter(canvas, presented, sample, release, true);
    }
    if (reason) canvas.dataset.rendererReason = reason;
    canvas.addEventListener('webglcontextrestored', () => redraw());
    if (image) backend.setCursorImage(image);
  }
  function lost(reason) {
    freshCanvas();
    fallback(reason);
    redraw();
  }
  try {
    backend = await webgpuDesktop(canvas, presented, lost);
    if (!backend) fallback();
  } catch (error) {
    console.warn('Dawn WebGPU initialization:', error.message);
    freshCanvas();
    fallback('webgpu_initialization_failed');
  }
  return {
    get windowFrames() {
      return backend.windowFrames;
    },
    get motion() {
      return backend.motion;
    },
    // The device draws the pointer over the desktop itself.
    get overlay() {
      return backend.overlay;
    },
    get kind() {
      return canvas.dataset.renderer;
    },
    // The guest's frame whose atlas rows this device holds; 0 for none.
    get atlasSerial() {
      return backend.atlasSerial;
    },
    // Device pixels per shell unit of this desktop.
    density(width, height, ratio) {
      return backend.overlay ? desktopDensity(width, height, ratio, backend.limit) : 1;
    },
    show(reply) {
      if (backend.motion || reply.pixels) backend.show(reply);
    },
    patch(p) {
      backend.patch(p);
    },
    cursor(at) {
      backend.cursor(at);
    },
    setCursorImage(next) {
      image = next;
      backend.setCursorImage(next);
    },
    stop() {
      backend.stop();
    }
  };
}

// Keep the guest grid legible at normal desktop size. Smaller viewports
// scale uniformly from the shell's compact layout. Bound memory on wide
// displays before allocating storage in either runtime. Both sizes here
// are in logical shell units.
export function desktopSize(w, h) {
  w = Math.max(1, w);
  h = Math.max(1, h);
  const scale = Math.min(
    Math.max(1, 320 / w, 380 / h),
    4096 / w,
    4096 / h,
    Math.sqrt(uhdPixels / (w * h))
  );
  return { width: Math.max(320, Math.floor(w * scale)), height: Math.max(380, Math.floor(h * scale)) };
}

// The guest lays out its UI once in logical units. On a GPU the brushes
// and glyphs are then rasterized at the density of the whole display.
export function desktopViewport(w, h, ratio, device) {
  const scale = desktopScale(w, h);
  const { width, height } = desktopSize(w / scale, h / scale);
  const density = device?.density(width, height, scale * (ratio || 1)) ?? 1;
  return { width, height, density, scale };
}

// Whole device pixels per shell unit: the requested ratio rounded up,
// so the canvas is never enlarged for presentation, and no more than three.
// A desktop too large for the device's textures, or for a reasonable amount
// of GPU memory, is drawn less densely.
export function desktopDensity(width, height, ratio, limit) {
  let density = Math.min(3, Math.max(1, Math.ceil((ratio || 1) - 0.05)));
  while (
    density > 1 &&
    (width * density > limit || height * density > limit || width * height * density * density > 20e6)
  )
    density--;
  return density;
}
