import { applyFace } from './outline.mjs';
// A fresh instance of the already verified DisplayOS. No service port,
// kernel capabilities, document, URL or user-chosen executable is passed in.
import { notePainter } from './painter.mjs';
import { validate } from '../workspace.mjs';

let painter, sequence = 0, plan;
self.onmessage = async ({ data }) => {
  try {
    if (data.id !== sequence++) throw Error('入力の順序が変わりました。');
    if (!data.id) {
      if (!(data.module instanceof WebAssembly.Module) || WebAssembly.Module.imports(data.module).length)
        throw Error('隔離できない描画モジュールです。');
      const api = (await WebAssembly.instantiate(data.module)).exports;
      applyFace(api,data.face);
      painter = notePainter(api);
      plan = data.plan;
      self.postMessage({ id:0 });
    } else {
      const result = painter.draw(validate(data.input), plan, data.id !== 1);
      self.postMessage({ id:data.id, ...result }, [result.pixels.buffer]);
    }
  } catch (error) {
    self.postMessage({ id:data.id, error:error.message });
  }
};
