// A city invention is a closed plan for the bundled DisplayOS, never downloaded code.
// Only the renderer and transport are replaceable. The document, editor, task and
// service connections stay in their original domains through every switch.
import { composition } from '../workspace.mjs';

export const width = 1024, height = 576;
const whole = [0, 0, width, height];
const encoder = new TextEncoder();
export const plans = Object.freeze([
  '毎回すべて描く',
  '背景を再利用',
  '変化した領域を描く',
  '変化した領域を描いて転送'
]);
export function assertPlan(plan) {
  if (!Number.isInteger(plan) || plan < 1 || plan >= plans.length) throw Error('未対応の描画手順です。');
  return plan;
}

export function notePainter(api) {
  let loaded = null;
  function compilePanel(task) {
    const fields = task.fields ?? [];
    const ptr = api.input_buffer();
    new Uint8Array(api.memory.buffer, ptr, fields.length).set(fields);
    const count = api.compile_note_panel(fields.length);
    if (!count) throw Error('依頼したパネルをコンパイルできません。');
    return new Uint8Array(api.memory.buffer, ptr, count).slice();
  }
  function draw(state, plan, contiguous) {
    if (plan !== 0) assertPlan(plan);
    const ptr = api.input_buffer();
    const key = state.task ? (state.task.fields ?? []).join(',') : null;
    if (key !== loaded) {
      const program = state.task ? compilePanel(state.task) : new Uint8Array();
      new Uint8Array(api.memory.buffer, ptr, program.length).set(program);
      if (!api.load_panel(program.length)) throw Error('パネルプログラムの読み込みに失敗しました。');
      loaded = key;
    }
    const config = encoder.encode(composition(state)), note = encoder.encode(state.note);
    const input = new Uint8Array(api.memory.buffer, ptr, 8192);
    input.set(config);
    input.set(note, config.length);
    const frame = plan ? api.render_note_update(config.length, note.length, Math.min(2, plan))
                       : api.render(config.length, note.length);
    if (!frame) throw Error('Dawn が構成を受理できませんでした。');
    const damage = plan === 3 && contiguous
      ? [...new Uint32Array(api.memory.buffer, api.note_damage(), 4)] : whole;
    const [x, y, w, h] = damage;
    if (x + w > width || y + h > height || (!w !== !h)) throw Error('更新する領域が不正です。');
    const screen = new Uint8ClampedArray(api.memory.buffer, frame, width * height * 4);
    let pixels;
    if (w === width) pixels = screen.slice(4 * y * width, 4 * (y + h) * width);
    else {
      pixels = new Uint8ClampedArray(w * h * 4);
      for (let i = 0; i < h; i++) {
        const start = ((y + i) * width + x) * 4;
        pixels.set(screen.subarray(start, start + w * 4), i * w * 4);
      }
    }
    const values = state.task ? [...new Int32Array(api.memory.buffer, api.panel_values(), 3)] : null;
    const rect = [...new Int32Array(api.memory.buffer, api.editor_rect(), 4)];
    return { pixels, damage, rect, values };
  }
  return { draw, compilePanel };
}

export function presentNote(ctx, reply) {
  const [x, y, w, h] = reply.damage;
  if (w && h) ctx.putImageData(new ImageData(reply.pixels, w, h), x, y);
}

// Exact comparison is outside the timed path. Each side of a trial paints
// the actual reconstructed frame, not a hash supplied by an inventor.
export function equalPixels(a, b) {
  if (a.byteLength !== b.byteLength || a.byteLength !== width * height * 4) return false;
  const left = new Uint32Array(a.buffer, a.byteOffset, a.byteLength / 4);
  const right = new Uint32Array(b.buffer, b.byteOffset, b.byteLength / 4);
  for (let i = 0; i < left.length; i++) if (left[i] !== right[i]) return false;
  return true;
}
export function sameLayout(a, b) {
  return JSON.stringify(a.rect) === JSON.stringify(b.rect)
    && JSON.stringify(a.values) === JSON.stringify(b.values);
}
