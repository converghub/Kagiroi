// The same topology shipped with the native service is an input to this boot.
async function readTopology(record) {
  if (!record || !Number.isSafeInteger(record.size) || record.size <= 0 || !/^sha256-[A-Za-z0-9+/]{43}=$/.test(record.integrity)) {
    throw new Error('起動構成のダイジェストがありません。');
  }
  const response = await fetch('./orch_topology.toml', {integrity:record.integrity,redirect:'error'});
  if (!response.ok) throw new Error('起動構成を取得できません。');
  const bytes = new Uint8Array(await response.arrayBuffer());
  if (bytes.length !== record.size) throw new Error('起動構成の長さが不正です。');
  return bytes;
}

export async function startSupervisor(module, record, kernel) {
  // The topology is independent of compilation. Its checks must still
  // finish before the supervisor can take the kernel hand-over.
  const [compiled, booted, bytes] = await Promise.all([module, kernel, readTopology(record)]);
  // The supervisor's kernel imports are the kernel's own exports: it takes
  // the boot hand-over and asks for execution units itself, with no page
  // code in between.
  const {exports: supervisor} = await WebAssembly.instantiate(compiled, {kagiroi_kernel: booted.supervisorImports});
  const pointer = supervisor.topology_input(bytes.length);
  if (!pointer) throw new Error('起動構成の長さが不正です。');
  new Uint8Array(supervisor.memory.buffer, pointer, bytes.length).set(bytes);
  if (!supervisor.boot(bytes.length)) throw new Error('OrchestratorOS が起動構成またはカーネルからの引き渡しを受理できません。');
  return supervisor;
}
