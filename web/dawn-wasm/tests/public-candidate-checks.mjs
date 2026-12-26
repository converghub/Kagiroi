// The checks of the public-candidate verification that need no browser:
// which bytes may be read as a file of the bundle, and how everything a
// session received is accounted for. `public-candidate.mjs` uses them for
// every boot; `public-candidate-checks.test.mjs` tries them on made-up input.
import { createHash } from 'node:crypto';

export const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

// The hash the inventory gives for `file`. The inventory itself is named by
// the generation, which is its hash.
export const inventoryHash = (bundle, file) => (file === 'assets.json' ? bundle.generation : bundle.assets[file]);

// The bytes of a file of the bundle, given back only when they are the bytes
// the inventory names. Nothing of a file is read before this.
export function inventoried(bundle, file, bytes) {
  const expected = inventoryHash(bundle, file);
  if (!expected) throw Error(file + ' is not in the inventory');
  if (sha256(bytes) !== expected) throw Error('the bytes of ' + file + ' are not the bytes the inventory names');
  return bytes;
}

// Accounts for every response a session received from the origin. A response
// is one of two things: the entry page that names this generation (the same
// bytes that were read to find the generation), or a file of this generation
// whose bytes the inventory names. Anything else is `unexpected`, with the
// reason: it is neither dropped nor passed over.
export function account(responses, bundle) {
  const entry = [], fetched = [], unexpected = [];
  for (const response of responses) {
    const refuse = (why, detail) => unexpected.push({ path: response.path, status: response.status, why, ...(detail ? { detail } : {}) });
    if (response.path === bundle.entry.path) {
      if (response.status !== 200) refuse('entry_status');
      else if (response.unread || response.sha256 !== bundle.entry.sha256) refuse('entry_bytes_differ');
      else entry.push({ path: response.path, bytes: response.bytes, sha256: response.sha256 });
      continue;
    }
    if (!response.path.startsWith(bundle.path)) { refuse('outside_generation'); continue; }
    const file = response.path.slice(bundle.path.length) || 'index.html';
    const expected = inventoryHash(bundle, file);
    if (!expected) refuse('not_in_inventory');
    else if (response.status !== 200) refuse('status');
    // Bytes that could not be read are not known to be the inventory's.
    else if (response.unread) refuse('body_unread', String(response.unread));
    else if (response.sha256 !== expected) refuse('bytes_differ');
    else fetched.push({ ...response, file });
  }
  return { entry, fetched, unexpected };
}

// A successful notes window belongs to this page generation and a fresh
// normal boot. This also checks read-only attempts while a writer lease retires.
export function memoBootAttempt(record, generation, previous) {
  if (!record || record.page?.generation !== generation || record.page.mode !== 'normal'
      || record.operable !== true || record.failed_stage !== null) throw Error('memo boot does not belong to the operable generation');
  const id = record.page.kernel_boot;
  if (id === null || id === undefined || id === '' || previous.has(id)) throw Error('missing or repeated memo boot');
  previous.add(id);
  return id;
}
