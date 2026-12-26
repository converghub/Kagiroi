// SPDX-License-Identifier: MIT
// PE32 clients, including the Microsoft runtime during exit, read these
// process parameters directly through the PEB at FS:[0x30].
export function installProcessParameters(api) {
  const p = api.p,
    m = api.m;
  const size = 0x290,
    params = p.heap.alloc(size, true);
  m.w32(p.peb + 0x10, params);
  m.w32(params, size);
  m.w32(params + 4, size);
  m.w32(params + 8, 1); // RTL_USER_PROC_PARAMS_NORMALIZED (absolute pointers)
  const standard = api.lookup('kernel32.dll', 'GetStdHandle').fn;
  for (let i = 0; i < 3; i++) m.w32(params + 0x18 + 4 * i, standard(0xfffffff6 - i));
  const putString = (offset, text, existing) => {
    const ptr = existing ?? p.heap.string(text, true);
    const bytes = Math.min(text.length * 2, 0xfffc);
    m.w16(params + offset, bytes);
    m.w16(params + offset + 2, bytes + 2);
    m.w32(params + offset + 4, ptr);
    return ptr;
  };
  putString(0x38, p.exePath.replaceAll('/', '\\'));
  putString(0x40, p.commandLine, p.commandW);
  let directory, env;
  const updateDirectory = () => {
    const previous = directory;
    directory = putString(0x24, p.vfs.cwd.replaceAll('/', '\\'));
    if (previous) p.heap.free(previous);
  };
  const updateEnv = () => {
    const values = [...p.environment].sort(([a], [b]) =>
      a.toUpperCase().localeCompare(b.toUpperCase())
    );
    const previous = env;
    env = p.heap.string(values.map(([k, v]) => k + '=' + v).join('\0') + '\0', true);
    m.w32(params + 0x48, env);
    if (previous) p.heap.free(previous);
  };
  updateDirectory();
  updateEnv();
  for (const [name, update] of [
    ['SetCurrentDirectory', updateDirectory],
    ['SetEnvironmentVariable', updateEnv]
  ]) {
    for (const suffix of ['A', 'W']) {
      const fn = api.lookup('kernel32.dll', name + suffix);
      if (!fn) continue;
      api.add('kernel32.dll', name + suffix, fn.argc, (...args) => {
        const result = fn.fn(...args);
        if (result) update();
        return result;
      });
    }
  }
}
