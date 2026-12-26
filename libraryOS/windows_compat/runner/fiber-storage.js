// SPDX-License-Identifier: MIT

export function installFiberStorage(api) {
  const fiberSlots = new Map();
  const releaseFiberSlot = (index) => {
    const slot = fiberSlots.get(index);
    if (!slot) return api.fail(87);
    fiberSlots.delete(index);
    return slot.proc && slot.value ? api.p.call(slot.proc, [slot.value], () => 1) : 1;
  };
  api.add('kernel32.dll', 'FlsAlloc', 1, (proc) => {
    for (let index = 1; index <= 128; index++) {
      if (!fiberSlots.has(index)) {
        fiberSlots.set(index, { proc, value: 0 });
        return index;
      }
    }
    return api.fail(8, 0xffffffff);
  });
  api.add('kernel32.dll', 'FlsGetValue', 1, (index) => {
    const slot = fiberSlots.get(index);
    if (!slot) return api.fail(87);
    api.p.setError(0);
    return slot.value;
  });
  api.add('kernel32.dll', 'FlsSetValue', 2, (index, value) => {
    const slot = fiberSlots.get(index);
    if (!slot) return api.fail(87);
    slot.value = value;
    return 1;
  });
  api.add('kernel32.dll', 'FlsFree', 1, releaseFiberSlot);
  const onThreadExit = (code) => {
    const keys = Array.from(fiberSlots.keys());
    const step = () => {
      while (keys.length) {
        const index = keys.pop();
        if (!fiberSlots.has(index)) continue;
        const result = releaseFiberSlot(index);
        if (result?.call) return api.p.call(result.call.address, result.call.args, step);
      }
      api.p.exit(code);
      return 0;
    };
    return step();
  };
  api.add('kernel32.dll', 'ExitThread', 1, onThreadExit);
  api.add('kernel32.dll', 'ExitProcess', 1, onThreadExit);
}
