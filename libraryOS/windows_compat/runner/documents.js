// SPDX-License-Identifier: MIT
// Only the selected document crosses between the process VFS and the caller's guest directory.
export function selectedDocument(
  source,
  destination,
  read = readSelectedDocument,
  publish = publishDocumentCopy
) {
  if (
    !source?.startsWith('/') ||
    source.includes('\0') ||
    (destination &&
      (!destination.startsWith('/') || destination.includes('\0') || destination.endsWith('/')))
  )
    throw Error('use absolute guest file paths for documents');
  const name = source.slice(source.lastIndexOf('/') + 1);
  if (!name || name === '.' || name === '..' || /[<>:"|?*\\\x00-\x1f]/.test(name))
    throw Error('invalid Windows document name');
  const path = 'C:/Drawings/' + name;
  const data = new Uint8Array(read(source));
  const dot = destination?.lastIndexOf('.') ?? -1;
  const ext = dot > (destination?.lastIndexOf('/') ?? 0) + 1 ? dot : destination?.length || 0;
  let revision = 0,
    previous = null;
  return {
    entry: { path, data },
    path: path.replaceAll('/', '\\'),
    bind(vfs) {
      previous = vfs.get(path)?.data;
    },
    poll(vfs) {
      if (!destination) return null;
      const node = vfs.get(path);
      if (
        !node ||
        node.directory ||
        node.deletePending ||
        node.deleteOnCloseObjects ||
        node.openObjects ||
        node.data === previous
      )
        return null;
      // VFS writes replace the byte array. Do not export access-time changes or duplicate saves.
      if (
        revision &&
        previous &&
        previous.length === node.data.length &&
        previous.every((b, i) => b === node.data[i])
      ) {
        previous = node.data;
        return null;
      }
      for (let tries = 0; tries < 4096; tries++) {
        revision++;
        const target =
          revision === 1
            ? destination
            : destination.slice(0, ext) + '.' + revision + destination.slice(ext);
        if (publish(target, node.data.buffer)) {
          previous = node.data;
          return target;
        }
      }
      throw Error('too many existing versions at the requested save-copy path');
    }
  };
}
