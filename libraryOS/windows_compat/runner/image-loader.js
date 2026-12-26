// SPDX-License-Identifier: MIT

// The runner exclusively owns each freshly read, digest-checked byte array.
// Transfer it to the private VFS once. Existing lazy entries still verify
// their bytes on first use, and ordinary VFS writes keep copying their input.
export function takePackageFile(entry) {
  if (entry.openBytes) return entry;
  let bytes = entry.data;
  if (!(bytes instanceof Uint8Array)) throw Error('Missing package bytes: ' + entry.path);
  entry.data = null;
  return {
    path: entry.path,
    size: bytes.length,
    openBytes() {
      if (!bytes) throw Error('Package member already transferred');
      const data = bytes;
      bytes = null;
      return data;
    }
  };
}

// PELoader calls this on its own parsed image, before mapping any pages.
// A DLL can be an import, never the process executable.
export function validateImage(image, main) {
  if (main && (image.isDll || (image.characteristics & 0x1000) || !(image.characteristics & 2)))
    throw Error('Not a Windows user executable');
  image.validateRunnable();
}

// PELoader already combined section rights on shared pages. Clear the whole
// image first, including holes. Only join consecutive pages with equal rights.
export function protectImage(memory, base, size, permissions) {
  memory.protect(base, size, '');
  let start, end, rights;
  for (const [page, perm] of permissions) {
    if (end !== page || rights !== perm) {
      if (start !== undefined) memory.protect(start * 4096, (end - start) * 4096, rights);
      start = page;
      rights = perm;
    }
    end = page + 1;
  }
  if (start !== undefined) memory.protect(start * 4096, (end - start) * 4096, rights);
}
