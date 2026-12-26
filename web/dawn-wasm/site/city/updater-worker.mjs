// No instance, authority or note is passed to the evaluator. Keep DOM work
// out of both timed variants and return the complete set of wait samples.
import { evaluate, train } from './updater-trials.mjs';

self.onmessage = async ({ data: { operation, input, state, hint } }) => {
  self.onmessage = null;
  const waits = [];
  const report = (stage, ms) => waits.push([stage, ms]);
  const progress = text => self.postMessage({ text });
  try {
    const result = operation === 'train'
      ? await train(input, state, progress, report, hint)
      : await evaluate(input, state, progress, report);
    self.postMessage({ result, waits });
  } catch (error) {
    self.postMessage({ error: error.message, waits });
  }
};
