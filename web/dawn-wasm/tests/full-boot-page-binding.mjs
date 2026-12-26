// Executed in the real, uninstrumented browser by full-boot-witness.mjs.
export async function readBootPageBinding(href = location.href, request = fetch) {
  const directory = new URL('./', href), generation = directory.pathname.split('/').at(-2);
  const read = async file => {
    const response = await request(new URL(file, directory), { redirect: 'error', cache: 'no-store' });
    if (response.status !== 200) throw Error('unable to read ' + file);
    const bytes = await response.arrayBuffer();
    const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map(b => b.toString(16).padStart(2,'0')).join('');
    return { bytes, digest };
  };
  const inventory = await read('assets.json');
  if (inventory.digest !== generation) throw Error('inventory does not match the current page');
  const assets = JSON.parse(new TextDecoder().decode(inventory.bytes));
  const system = await read('system.json');
  if (system.digest !== assets['system.json']) throw Error('system metadata differs from the inventory');
  const { source_revision, source_generation } = JSON.parse(new TextDecoder().decode(system.bytes));
  return { generation, source_revision, source_generation, system_sha256: system.digest, directory: directory.href };
}
