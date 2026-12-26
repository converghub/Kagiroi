import { buffers, growExpanse } from './expanse-plan.mjs';

// Grow the outer world beside the page, so that opening the city never
// waits for it. The name says which of the two worlds is wanted.
const world=growExpanse(self.name==='day');
self.postMessage(world,buffers(world));
self.close();
