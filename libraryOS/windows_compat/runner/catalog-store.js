// SPDX-License-Identifier: MIT
// Read the active P2 generation. kagiroi-pkg owns all changes to this store.
export function installedApplication(profile, catalogue, load, shaText) {
  const field = (table, name, match) => {
    const row = table.split('\n').filter(line => line.startsWith(name + ' = '));
    if (row.length !== 1) throw Error('Invalid package metadata: ' + name);
    const value = match.exec(row[0].slice(name.length + 3));
    if (!value) throw Error('Invalid package metadata: ' + name);
    return value[1];
  };
  const digest = /^"sha256:([0-9a-f]{64})"$/;
  const quoted = /^"([A-Za-z0-9_.+-]+)"$/;
  const read = path => {
    const value = load(path);
    if (typeof value !== 'string') throw Error('Run pkg install ' + catalogue.name + ' first');
    return value;
  };
  const pointer = read(profile + '/profiles/user/current');
  const number = field(pointer, 'number', /^([1-9][0-9]{0,19})$/);
  const generation = read(profile + '/profiles/user/generations/' + number + '.toml');
  if (field(pointer, 'profile', quoted) !== 'user' || shaText(generation) !== field(pointer, 'id', digest))
    throw Error('Invalid package generation');
  const records = generation.split('\n[[package]]\n').slice(1);
  const app = records.find(row => field(row, 'name', quoted) === catalogue.name);
  if (!app || field(app, 'version', quoted) !== catalogue.version)
    throw Error('Run pkg install ' + catalogue.name + ' first');
  const id = field(app, 'id', digest);
  const definition = read(profile + '/packages/sha256-' + id + '/manifest.toml');
  if (shaText(definition) !== id || field(definition.split('\n[')[0], 'name', quoted) !== catalogue.name ||
      field(definition, 'revision', quoted) !== catalogue.installer_sha256)
    throw Error('Package origin differs from the catalogue');
  const objects = profile + '/objects/sha256-';
  const raw = read(objects + catalogue.application_manifest_sha256);
  if (shaText(raw) !== catalogue.application_manifest_sha256) throw Error('Invalid application manifest');
  return { manifest: JSON.parse(raw), objects, association: catalogue.document_association };
}

// Reserve the file's uncompressed size up front. The ordinary VFS owns it
// once its content is requested or the Windows process replaces it.
export function addPackageFile(vfs, path, entry) {
  if (!Number.isSafeInteger(entry.size) || entry.size < 0 ||
      entry.size > vfs.limit - vfs.bytes || vfs.exists(path))
    throw Error('Invalid installed file size or path');
  vfs.writeFile(path, new Uint8Array(0));
  vfs.bytes += entry.size;
  const node = vfs.get(path);
  const replace = value => {
    Object.defineProperty(node, 'data', { value, writable: true, enumerable: true, configurable: true });
    return value;
  };
  Object.defineProperty(node, 'data', {
    enumerable: true, configurable: true,
    get() {
      const bytes = entry.openBytes();
      if (!(bytes instanceof Uint8Array) || bytes.length !== entry.size)
        throw Error('Installed file size changed: ' + path);
      return replace(bytes);
    },
    set: replace
  });
}

// This is HKCR in the installed application's private Windows environment.
export function registerDocumentAssociation(guest, association, executable) {
  if (!association) return;
  const { extension, prog_id: progId, open_arguments: args } = association;
  if (!/^\.[a-z0-9]{1,16}$/i.test(extension) || !/^[a-z0-9][a-z0-9.-]{0,126}$/i.test(progId) ||
      !Array.isArray(args) || !args.length || args.length > 9 ||
      args.some((arg, i) => arg !== '%' + (i + 1)) || /["\x00-\x1f]/.test(executable))
    throw Error('Invalid document association in package catalogue');
  const command = [executable.replaceAll('/', '\\'), ...args].map(arg => '"' + arg + '"').join(' ');
  const setValue = guest.apis.lookup('shlwapi.dll', 'SHSetValueW').fn;
  for (const [key, value] of [[extension, progId], [progId, progId], [progId + '\\shell\\open\\command', command]]) {
    const subkey = guest.heap.string(key, true);
    const data = guest.heap.string(value, true);
    try {
      if (setValue(0x80000000, subkey, 0, 1, data, 2 * (value.length + 1)) !== 0)
        throw Error('Could not register private document association');
    } finally {
      guest.heap.free(data);
      guest.heap.free(subkey);
    }
  }
}
