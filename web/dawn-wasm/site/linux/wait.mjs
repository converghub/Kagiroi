import { GuestError } from './machine.mjs';

export function waitFor(waiters, signal) {
  return new Promise((resolve, reject) => {
    const done = () => {
      cleanup();
      resolve();
    };
    const abort = () => {
      cleanup();
      reject(new GuestError(4));
    };
    function cleanup() {
      waiters.delete(done);
      signal?.removeEventListener('abort', abort);
    }
    if (signal?.aborted) return abort();
    waiters.add(done);
    signal?.addEventListener('abort', abort, { once: true });
  });
}

export function interruptible(promise, signal) {
  return new Promise((resolve, reject) => {
    const cancel = () => reject(new GuestError(4));
    if (signal.aborted) cancel();
    else signal.addEventListener('abort', cancel, { once: true });
    Promise.resolve(promise)
      .then(resolve, reject)
      .finally(() => signal.removeEventListener('abort', cancel));
  });
}

export function sleepUntil(end, signal, clock = () => performance.now()) {
  return new Promise((resolve, reject) => {
    let timer;
    const abort = () => {
      clearTimeout(timer);
      reject(new GuestError(4));
    };
    function poll() {
      const left = end - clock();
      if (left > 0)
        timer = setTimeout(poll, Math.min(0x7fffffff, Math.ceil(left)));
      else {
        signal.removeEventListener('abort', abort);
        resolve(0);
      }
    }
    if (signal.aborted) return abort();
    signal.addEventListener('abort', abort, { once: true });
    poll();
  });
}
