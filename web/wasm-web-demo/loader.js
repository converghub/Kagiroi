const element = id => document.getElementById(id);
const status = message => { element('status-line').textContent = 'status: ' + message; };
const canvas = element('fb');
const ctx = canvas.getContext('2d');
const start = element('start-btn');
const pause = element('pause-btn');
const reset = element('reset-btn');
const save = element('save-plan');
const storageKey = 'kagiroi-demo-plan';

async function read(path, decode) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 5000);
  try {
    const response = await fetch(path, { signal: controller.signal });
    if (!response.ok) throw new Error(path + ' HTTP ' + response.status);
    return await decode(response);
  } finally {
    clearTimeout(timer);
  }
}

async function loadPlan() {
  const text = await read('plan.json', response => response.text());
  JSON.parse(text);
  element('plan-view').textContent = text;
  const size = new TextEncoder().encode(text).length;
  const label = element('storage-state');
  try {
    if (localStorage.getItem(storageKey) === text) label.textContent = 'saved';
  } catch {
    label.textContent = 'unavailable';
    return;
  }
  if (size > 32 * 1024) {
    label.textContent = 'over 32 KiB';
    return;
  }
  save.disabled = false;
  save.onclick = () => {
    try {
      localStorage.setItem(storageKey, text);
      label.textContent = 'saved (' + size + ' bytes)';
    } catch {
      label.textContent = 'unavailable';
    }
  };
}

async function loadModule() {
  if (typeof DecompressionStream === 'function') {
    try {
      const bytes = await read('policy_demo.wasm.gz', response =>
        new Response(response.body.pipeThrough(new DecompressionStream('gzip'))).arrayBuffer());
      return await WebAssembly.compile(bytes);
    } catch (error) {
      console.warn('Using the uncompressed module', error);
    }
  }
  return WebAssembly.compile(await read('policy_demo.wasm', response => response.arrayBuffer()));
}

let compiled, wasm, frame;
let ticks = 0, frames = 0, lastFrame, meterStart;

// The module owns its input counters. A fresh instance resets them without
// sending an invented input event or installing duplicate event handlers.
function resetInput() {
  const next = new WebAssembly.Instance(compiled, {}).exports;
  if (next.framebuffer_len() !== canvas.width * canvas.height * 4) {
    throw new Error('framebuffer size mismatch');
  }
  wasm = next;
  element('input-count').textContent = '0';
  element('input-last').textContent = '-';
}

function input(kind, code) {
  if (!wasm) return;
  wasm.push_input_event(kind, code);
  const stats = new DataView(wasm.memory.buffer, wasm.input_stats_ptr(), 12);
  element('input-count').textContent = stats.getUint32(0, true);
  element('input-last').textContent = stats.getUint32(4, true) + '/' + stats.getUint32(8, true);
}

function stop(reason) {
  cancelAnimationFrame(frame);
  start.disabled = false;
  pause.disabled = true;
  element('fps').textContent = '0 fps';
  status(reason);
}

function render(time) {
  if (time - lastFrame > 2000) return stop('watchdog tripped');
  lastFrame = time;
  try {
    wasm.render_frame(++ticks);
    const pixels = new Uint8ClampedArray(wasm.memory.buffer, wasm.framebuffer_ptr(), wasm.framebuffer_len());
    ctx.putImageData(new ImageData(pixels, canvas.width, canvas.height), 0, 0);
  } catch (error) {
    return stop('render failed: ' + error);
  }
  frames++;
  if (time - meterStart >= 1000) {
    element('fps').textContent = Math.round(1000 * frames / (time - meterStart)) + ' fps';
    frames = 0;
    meterStart = time;
  }
  frame = requestAnimationFrame(render);
}

pause.disabled = reset.disabled = true;
start.onclick = async () => {
  start.disabled = true;
  try {
    if (!wasm) {
      status('loading wasm');
      compiled = await loadModule();
      resetInput();
    }
    frames = 0;
    meterStart = lastFrame = performance.now();
    frame = requestAnimationFrame(render);
    pause.disabled = reset.disabled = false;
    status('running');
  } catch (error) {
    stop('wasm load failed: ' + error);
  }
};
pause.onclick = () => stop('paused');
reset.onclick = resetInput;
window.addEventListener('keydown', event => input(1, event.keyCode || 0));
canvas.addEventListener('pointermove', event => input(2, ((event.clientX & 0xffff) << 16) | (event.clientY & 0xffff)));
canvas.addEventListener('click', event => input(3, event.button));
loadPlan().catch(error => { element('plan-view').textContent = 'plan.json の取得に失敗しました。' + error; });
