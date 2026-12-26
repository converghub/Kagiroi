// Checks of sidecar.mjs that need no provider and no dependency: the six Task
// tools against a real directory (scope, symlinks, `.git`, limits), the typed
// reasons of a run that did not complete, the credential and environment
// guards, and where the API key goes (stand-ins for the binary and the SDK, a
// made-up key). Run by the crate's tests under the pinned Node:
//   node sidecar_check.mjs
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { consultationOptions, Copy, taskTools, LIMITS, classify, finalReason, readApiKey, authRefusal, accountRefusal, forbiddenEnvNames, modelName } from './sidecar.mjs';

// The tools write their frames to stdout; the checks read what the tools return.
// A check may make file writes short or empty (`short.limit` bytes per call).
const write = fs.writeSync;
const short = { limit: null };
fs.writeSync = (fd, data, offset, length, ...rest) => {
  if (fd === 1) return data.length - (offset || 0);
  if (short.limit === 0) return 0;
  if (short.limit !== null && typeof length === 'number') return write(fd, data, offset, Math.min(length, short.limit), ...rest);
  return write(fd, data, offset, length, ...rest);
};

// One check at a time: a check that makes writes short must not reach another's files.
let checks = 0;
let chain = Promise.resolve();
function check(name, fn) {
  chain = chain.then(async () => { try { await fn(); } catch (error) { console.error('FAIL ' + name); throw error; } checks++; });
}
// The handlers never look at the schema library; any chainable stand-in will do.
const z = new Proxy(function () {}, { get: () => z, apply: () => z });

function world(scope, limits) {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'kagiroi-sidecar-check-')));
  const outside = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'kagiroi-sidecar-outside-')));
  fs.mkdirSync(path.join(root, 'src/deep'), { recursive: true });
  fs.mkdirSync(path.join(root, 'docs'));
  fs.mkdirSync(path.join(root, '.git'));
  fs.writeFileSync(path.join(root, 'src/lib.rs'), 'pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    1 + 1\n}\n');
  fs.writeFileSync(path.join(root, 'src/deep/mod.rs'), 'pub mod inner;\n');
  fs.writeFileSync(path.join(root, 'docs/notes.md'), '# notes\none two\n');
  fs.writeFileSync(path.join(root, '.git/config'), '[core]\n');
  fs.writeFileSync(path.join(root, 'src/blob.bin'), Buffer.from([1, 0, 2]));
  fs.writeFileSync(path.join(outside, 'secret.txt'), 'outside the copy\n');
  fs.symlinkSync(path.join(outside, 'secret.txt'), path.join(root, 'src/link.txt'));
  fs.symlinkSync(outside, path.join(root, 'src/linkdir'));
  const copy = new Copy(root, scope || ['src'], Object.assign({}, LIMITS, limits || {}));
  const tools = Object.fromEntries(taskTools(copy, z).map(tool => [tool.name, tool.handler]));
  const call = async (name, args) => { const out = await tools[name](args); return { text: out.content[0].text, error: out.isError === true }; };
  return { root, outside, copy, call, done: () => { fs.rmSync(root, { recursive: true, force: true }); fs.rmSync(outside, { recursive: true, force: true }); } };
}
const refused = (out, reason) => assert.deepEqual(out, { text: 'refused: ' + reason, error: true });

check('files of the copy are read, listed and searched', async () => {
  const w = world();
  const read = await w.call('read_file', { path: 'src/lib.rs' });
  assert.equal(read.error, false);
  assert.ok(read.text.startsWith('1\tpub fn one() -> u32 {\n2\t    1\n'));
  const part = await w.call('read_file', { path: 'src/lib.rs', offset: 5, limit: 1 });
  assert.equal(part.text, '5\tpub fn two() -> u32 {\n\n[lines 5-5 of 7; read on with offset 6]');
  // Reads are not limited to the change scope.
  assert.ok((await w.call('read_file', { path: 'docs/notes.md' })).text.includes('one two'));
  const top = await w.call('list_files', {});
  assert.equal(top.text, 'docs/\nsrc/', 'the .git directory is not listed');
  const all = await w.call('list_files', { path: 'src', recursive: true });
  assert.equal(all.text, 'src/blob.bin\nsrc/deep/\nsrc/lib.rs\nsrc/deep/mod.rs', 'symlinks are not listed');
  const found = await w.call('search', { pattern: 'fn (one|two)' });
  assert.equal(found.text, 'src/lib.rs:1: pub fn one() -> u32 {\nsrc/lib.rs:5: pub fn two() -> u32 {');
  assert.equal((await w.call('search', { pattern: '1 + 1', literal: true, path: 'src/lib.rs' })).text, 'src/lib.rs:6:     1 + 1');
  assert.equal((await w.call('search', { pattern: 'outside the copy' })).text, '[no match]', 'a symlink target is never searched');
  refused(await w.call('search', { pattern: '(' }), 'pattern_invalid');
  // A pattern that backtracks without end is stopped and refused; the program goes on.
  fs.writeFileSync(path.join(w.root, 'src/long.txt'), 'a'.repeat(60) + 'b\n');
  const began = Date.now();
  refused(await w.call('search', { pattern: '(a+)+$', path: 'src/long.txt' }), 'pattern_too_slow');
  assert.ok(Date.now() - began < 10000, 'stopped within its limit');
  assert.equal((await w.call('search', { pattern: 'fn one' })).text, 'src/lib.rs:1: pub fn one() -> u32 {');
  // A line longer than one reply is shown in part and is never called an empty file.
  const long = world(['src'], { max_read_reply_bytes: 64 });
  fs.writeFileSync(path.join(long.root, 'src/min.js'), 'x'.repeat(500) + '\nsecond\n');
  const head = await long.call('read_file', { path: 'src/min.js' });
  assert.ok(head.text.startsWith('1\t' + 'x'.repeat(16) + '\n[line 1 of 2 is 500 characters long; only its first 16 are shown. The file is not empty.]'), head.text);
  assert.equal((await long.call('read_file', { path: 'src/min.js', offset: 2 })).text, '2\tsecond\n');
  long.done();
  w.done();
});

check('nothing outside the copy, through a symlink or inside .git is reached', async () => {
  const w = world();
  for (const [p, reason] of [
    ['../secret.txt', 'path_outside_the_copy'], ['src/../../x', 'path_outside_the_copy'], ['./src/lib.rs', 'path_outside_the_copy'],
    ['/etc/hosts', 'path_must_be_relative_to_the_copy'], [path.join(w.root, 'src/lib.rs'), 'path_must_be_relative_to_the_copy'],
    ['src/link.txt', 'path_has_symlink'], ['src/linkdir/secret.txt', 'path_has_symlink'],
    ['.git/config', 'path_git_internal'], ['src\\lib.rs', 'path_invalid'], ['', 'path_invalid'], ['src/a\0b', 'path_invalid'],
    ['src/missing.rs', 'file_not_found'], ['src', 'path_not_regular_file'], ['src/blob.bin', 'file_not_text'],
  ]) refused(await w.call('read_file', { path: p }), reason);
  refused(await w.call('list_files', { path: 'src/linkdir' }), 'path_has_symlink');
  refused(await w.call('list_files', { path: 'src/lib.rs' }), 'path_not_directory');
  refused(await w.call('search', { pattern: 'x', path: '../' }), 'path_outside_the_copy');
  w.done();
});

check('writes stay inside the change scope and never follow a symlink', async () => {
  const w = world(['src', 'docs/notes.md']);
  const edit = await w.call('edit_file', { path: 'src/lib.rs', old_string: '    1\n}', new_string: '    2\n}' });
  assert.deepEqual(edit, { text: 'edited src/lib.rs (1 replacement)', error: false });
  assert.ok(fs.readFileSync(path.join(w.root, 'src/lib.rs'), 'utf8').startsWith('pub fn one() -> u32 {\n    2\n}'));
  // A replacement text with `$` patterns is written as it is.
  await w.call('edit_file', { path: 'src/lib.rs', old_string: '1 + 1', new_string: "$& $1 $'" });
  assert.ok(fs.readFileSync(path.join(w.root, 'src/lib.rs'), 'utf8').includes("    $& $1 $'\n"));
  refused(await w.call('edit_file', { path: 'src/lib.rs', old_string: 'absent', new_string: 'x' }), 'old_string_not_found');
  refused(await w.call('edit_file', { path: 'src/lib.rs', old_string: 'pub fn', new_string: 'fn' }), 'old_string_not_unique');
  assert.equal((await w.call('edit_file', { path: 'src/lib.rs', old_string: 'pub fn', new_string: 'fn', replace_all: true })).text, 'edited src/lib.rs (2 replacements)');
  refused(await w.call('edit_file', { path: 'src/lib.rs', old_string: 'fn', new_string: 'fn', replace_all: true }), 'edit_changes_nothing');
  // A new file, with the directories it needs, inside the scope.
  assert.deepEqual(await w.call('write_file', { path: 'src/new/a.rs', content: 'pub fn a() {}\n' }), { text: 'created src/new/a.rs (14 bytes)', error: false });
  assert.equal(fs.statSync(path.join(w.root, 'src/new/a.rs')).mode & 0o777, 0o644, 'whatever the umask is');
  assert.equal(fs.statSync(path.join(w.root, 'src/new')).mode & 0o777, 0o755);
  assert.equal((await w.call('write_file', { path: 'docs/notes.md', content: '# new\n' })).text, 'replaced docs/notes.md (6 bytes)', 'an exact file in the scope');
  assert.deepEqual(await w.call('delete_file', { path: 'src/new/a.rs' }), { text: 'deleted src/new/a.rs', error: false });
  for (const [tool, args, reason] of [
    ['write_file', { path: 'docs/other.md', content: 'x' }, 'path_outside_change_scope'],
    ['write_file', { path: 'srcx/a.rs', content: 'x' }, 'path_outside_change_scope'],
    ['write_file', { path: 'Cargo.toml', content: 'x' }, 'path_outside_change_scope'],
    ['write_file', { path: '.git/hooks/pre-commit', content: 'x' }, 'path_git_internal'],
    ['write_file', { path: 'src/link.txt', content: 'x' }, 'path_has_symlink'],
    ['write_file', { path: 'src/linkdir/new.txt', content: 'x' }, 'path_has_symlink'],
    ['write_file', { path: 'src/deep', content: 'x' }, 'path_not_regular_file'],
    ['write_file', { path: 'src/日本語.rs', content: 'x' }, 'path_not_plain_ascii'],
    ['write_file', { path: 'src/nul.rs', content: 'a\0b' }, 'content_not_text'],
    ['edit_file', { path: 'docs/notes.md/x', old_string: 'a', new_string: 'b' }, 'path_parent_not_directory'],
    ['delete_file', { path: 'docs/other.md' }, 'path_outside_change_scope'],
    ['delete_file', { path: 'src/absent.rs' }, 'file_not_found'],
    ['delete_file', { path: 'src/link.txt' }, 'path_has_symlink'],
  ]) refused(await w.call(tool, args), reason);
  assert.equal(fs.readFileSync(path.join(w.outside, 'secret.txt'), 'utf8'), 'outside the copy\n', 'nothing outside was written');
  assert.deepEqual(fs.readdirSync(w.outside), ['secret.txt']);
  assert.ok(!fs.existsSync(path.join(w.root, '.git/hooks')));
  w.done();
});

check('a run is bounded: calls, bytes per write and bytes in all', async () => {
  const w = world(['src'], { max_tool_calls: 3, max_write_bytes: 16, max_total_write_bytes: 24 });
  refused(await w.call('write_file', { path: 'src/a.rs', content: 'x'.repeat(17) }), 'content_too_large');
  assert.equal((await w.call('write_file', { path: 'src/a.rs', content: 'x'.repeat(16) })).error, false);
  refused(await w.call('write_file', { path: 'src/b.rs', content: 'x'.repeat(9) }), 'write_budget_exhausted');
  refused(await w.call('read_file', { path: 'src/lib.rs' }), 'tool_budget_exhausted');
  assert.equal(w.copy.written, 16);
  const big = world(['src'], { max_file_bytes: 8 });
  refused(await big.call('read_file', { path: 'src/lib.rs' }), 'file_too_large');
  // An edit whose result cannot be stored is refused before it is built.
  const grow = world(['src'], { max_write_bytes: 200 });
  refused(await grow.call('edit_file', { path: 'src/lib.rs', old_string: 'u', new_string: 'x'.repeat(100), replace_all: true }), 'content_too_large');
  assert.ok(fs.readFileSync(path.join(grow.root, 'src/lib.rs'), 'utf8').includes('u32'), 'the file is as it was');
  w.done(); big.done(); grow.done();
});

check('a write is whole or it did not happen', async () => {
  const w = world(['src']);
  const before = fs.readFileSync(path.join(w.root, 'src/lib.rs'), 'utf8');
  const staged = () => fs.readdirSync(path.join(w.root, 'src')).filter(name => name.includes('kagiroi-write'));
  // The system takes three bytes per call: the write goes on until all of it is in.
  short.limit = 3;
  try {
    assert.deepEqual(await w.call('write_file', { path: 'src/note.txt', content: 'abcdefghij' }), { text: 'created src/note.txt (10 bytes)', error: false });
  } finally { short.limit = null; }
  assert.equal(fs.readFileSync(path.join(w.root, 'src/note.txt'), 'utf8'), 'abcdefghij');
  assert.equal(w.copy.written, 10);
  // The system takes nothing: refused, the file as it was, nothing counted, nothing left behind.
  short.limit = 0;
  try {
    refused(await w.call('write_file', { path: 'src/note.txt', content: 'replaced' }), 'write_incomplete');
    refused(await w.call('edit_file', { path: 'src/lib.rs', old_string: '    1\n}', new_string: '    2\n}' }), 'write_incomplete');
    refused(await w.call('write_file', { path: 'src/other.txt', content: 'new' }), 'write_incomplete');
  } finally { short.limit = null; }
  assert.equal(fs.readFileSync(path.join(w.root, 'src/note.txt'), 'utf8'), 'abcdefghij');
  assert.equal(fs.readFileSync(path.join(w.root, 'src/lib.rs'), 'utf8'), before);
  assert.ok(!fs.existsSync(path.join(w.root, 'src/other.txt')));
  assert.equal(w.copy.written, 10);
  assert.deepEqual(staged(), []);
  // Review of #187 (P2): the name of the staged file was already taken by a file of the
  // copy (outside the change scope). The create failed, and the cleanup removed that file.
  // The write is refused and the file that held the name is as it was.
  const narrow = world(['src/note.txt']);
  fs.writeFileSync(path.join(narrow.root, 'src/note.txt'), 'before\n');
  const taken = path.join(narrow.root, 'src', `.kagiroi-write-${process.pid}-1.tmp`);
  fs.writeFileSync(taken, 'not this run\'s file\n');
  refused(await narrow.call('write_file', { path: 'src/note.txt', content: 'after\n' }), 'write_failed:EEXIST');
  assert.equal(fs.readFileSync(taken, 'utf8'), 'not this run\'s file\n', 'the file that held the name is untouched');
  assert.equal(fs.readFileSync(path.join(narrow.root, 'src/note.txt'), 'utf8'), 'before\n');
  assert.equal(narrow.copy.written, 0);
  assert.equal(narrow.copy.changed.size, 0);
  // The next write uses the next name and goes through; the other file is still there.
  assert.deepEqual(await narrow.call('write_file', { path: 'src/note.txt', content: 'after\n' }), { text: 'replaced src/note.txt (6 bytes)', error: false });
  assert.equal(fs.readFileSync(taken, 'utf8'), 'not this run\'s file\n');
  narrow.done();
  // A replaced file keeps its own mode; the replacement is one rename.
  fs.chmodSync(path.join(w.root, 'src/note.txt'), 0o755);
  assert.equal((await w.call('write_file', { path: 'src/note.txt', content: 'x' })).error, false);
  assert.equal(fs.statSync(path.join(w.root, 'src/note.txt')).mode & 0o777, 0o755);
  assert.deepEqual(staged(), []);
  w.done();
});

check('what happens after a result that says success still decides the outcome', () => {
  const ok = { subtype: 'success', is_error: false, terminal_reason: 'completed', permission_denials: [], api_error_status: null };
  const clean = { ended: true, code: 0, signal: null };
  assert.equal(finalReason({ result: ok, child: clean }), null);
  // The reader threw after the result.
  assert.equal(finalReason({ result: ok, child: clean, readerError: new Error('socket closed') }), 'provider_stream_error_after_result');
  // The binary exited badly, was killed, or its exit was never seen.
  assert.equal(finalReason({ result: ok, child: { ended: true, code: 7, signal: null } }), 'provider_process_exit_abnormal');
  assert.equal(finalReason({ result: ok, child: { ended: true, code: 7, signal: null }, readerError: new Error('x') }), 'provider_stream_error_after_result');
  assert.equal(finalReason({ result: ok, child: { ended: true, code: null, signal: 'SIGKILL' } }), 'provider_process_exit_abnormal');
  assert.equal(finalReason({ result: ok, child: { ended: false, code: null, signal: null } }), 'provider_process_exit_unconfirmed');
  assert.equal(finalReason({ result: ok, child: null }), 'provider_process_exit_unconfirmed');
  // An error result keeps its own reason: the exception the SDK throws for it adds nothing.
  const auth = { subtype: 'success', is_error: true, terminal_reason: 'api_error', api_error_status: null };
  assert.equal(finalReason({ result: auth, assistantErrors: ['authentication_failed'], child: { ended: true, code: 1, signal: null }, readerError: new Error('error result') }), 'provider_auth_failed');
  // What was decided earlier stays.
  assert.equal(finalReason({ failure: 'provider_model_unavailable', result: null, child: clean }), 'provider_model_unavailable');
  assert.equal(finalReason({ stop: 'provider_model_mismatch', result: ok, child: clean }), 'provider_model_mismatch');
  assert.equal(finalReason({ result: ok, denied: 1, child: clean }), 'tool_permission_denied');
  assert.equal(finalReason({ result: null, child: clean }), 'provider_outcome_unknown');
});

check('a run that did not complete has a typed reason, and an unknown end is never success', () => {
  const ok = { subtype: 'success', is_error: false, terminal_reason: 'completed', permission_denials: [], api_error_status: null };
  assert.equal(classify(ok, []), null);
  assert.equal(classify(null, []), 'provider_outcome_unknown');
  // The measured shape of a missing login: an assistant error, with no status.
  const auth = { subtype: 'success', is_error: true, terminal_reason: 'api_error', api_error_status: null };
  assert.equal(classify(auth, ['authentication_failed']), 'provider_auth_failed');
  // The same result without that error is not an authentication failure.
  assert.equal(classify(auth, []), 'provider_api_error_unclassified');
  for (const [error, reason] of [['rate_limit', 'provider_rate_limited'], ['overloaded', 'provider_overloaded'], ['billing_error', 'provider_account_blocked'],
    ['account_on_hold', 'provider_account_blocked'], ['oauth_org_not_allowed', 'provider_account_blocked'], ['verification_required', 'provider_account_blocked'],
    ['model_not_found', 'provider_model_unavailable'], ['invalid_request', 'provider_request_rejected'], ['server_error', 'provider_server_error'],
    ['unknown', 'provider_api_error_unclassified'], ['something_new', 'provider_api_error_unclassified']]) assert.equal(classify(auth, [error]), reason, error);
  assert.equal(classify(Object.assign({}, auth, { api_error_status: 429 }), []), 'provider_rate_limited');
  assert.equal(classify(Object.assign({}, auth, { api_error_status: 529 }), []), 'provider_overloaded');
  assert.equal(classify({ subtype: 'error_max_turns', is_error: true, terminal_reason: 'max_turns' }, []), 'agent_turn_limit_reached');
  assert.equal(classify({ subtype: 'error_during_execution', is_error: true, terminal_reason: 'aborted_streaming' }, []), 'provider_interrupted');
  assert.equal(classify({ subtype: 'error_max_budget_usd', is_error: true }, []), 'provider_run_error');
  assert.equal(classify(Object.assign({}, ok, { terminal_reason: 'something_new' }), []), 'provider_api_error_unclassified');
  assert.equal(classify(Object.assign({}, ok, { is_error: undefined }), []), 'provider_api_error_unclassified');
  assert.equal(classify(Object.assign({}, ok, { permission_denials: [{ tool_name: 'Bash' }] }), []), 'tool_permission_denied');
});

check('only the given API key starts a run, and no other key or provider variable may be present', () => {
  const ok = { known: true, logged_in: true, auth_method: 'api_key', api_provider: 'firstParty', api_key_source: 'ANTHROPIC_API_KEY' };
  assert.equal(authRefusal(ok), null);
  assert.equal(authRefusal(Object.assign({}, ok, { known: false })), 'provider_auth_status_unknown');
  // A claude.ai login is refused like any other credential that is not the key.
  for (const other of [{ auth_method: 'claude.ai', api_key_source: null }, { auth_method: 'claude.ai' }, { logged_in: false, auth_method: 'none', api_key_source: null },
    { api_provider: 'bedrock' }, { api_key_source: 'apiKeyHelper' }, { api_key_source: '/login managed key' }, { api_key_source: null }])
    assert.equal(authRefusal(Object.assign({}, ok, other)), 'provider_api_key_not_used', JSON.stringify(other));
  // An answer that does not say which method or provider is unknown, not a wrong credential.
  assert.equal(authRefusal(Object.assign({}, ok, { auth_method: null })), 'provider_auth_status_unknown');
  assert.equal(authRefusal(Object.assign({}, ok, { api_provider: null })), 'provider_auth_status_unknown');
  // What the pinned binary answers with a key and no login.
  const account = { tokenSource: 'none', apiKeySource: 'ANTHROPIC_API_KEY', apiProvider: 'firstParty' };
  assert.equal(accountRefusal(account), null);
  assert.equal(accountRefusal(null), 'provider_auth_status_unknown');
  assert.equal(accountRefusal({ apiKeySource: 'ANTHROPIC_API_KEY' }), 'provider_auth_status_unknown');
  assert.equal(accountRefusal({ apiProvider: 'firstParty', subscriptionType: 'some-plan' }), 'provider_auth_status_unknown');
  for (const other of [{ apiProvider: 'vertex' }, { apiKeySource: 'none' }, { apiKeySource: 'user' }, { subscriptionType: 'some-plan' }, { tokenSource: 'claude.ai' }])
    assert.equal(accountRefusal(Object.assign({}, account, other)), 'provider_api_key_not_used', JSON.stringify(other));
  assert.equal(modelName('claude-fable-5-2[1m]'), 'claude-fable-5-2');
  assert.equal(modelName('claude-sonnet-5-5'), 'claude-sonnet-5-5');
  const names = ['ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'ANTHROPIC_BASE_URL', 'CLAUDE_CODE_USE_BEDROCK', 'CLAUDE_CODE_USE_VERTEX', 'CLAUDE_CONFIG_DIR',
    'CLAUDE_CODE_OAUTH_TOKEN', 'AWS_PROFILE', 'GOOGLE_APPLICATION_CREDENTIALS', 'OPENAI_API_KEY', 'SOME_API_KEY', 'OTHER_AUTH_TOKEN'];
  const kept = {};
  for (const name of names) { kept[name] = process.env[name]; process.env[name] = 'x'; }
  try { assert.deepEqual(forbiddenEnvNames(), [...names].sort()); } finally { for (const name of names) { if (kept[name] === undefined) delete process.env[name]; else process.env[name] = kept[name]; } }
  for (const name of ['HOME', 'USER', 'LOGNAME', 'PATH', 'LANG', 'TMPDIR', '__CF_USER_TEXT_ENCODING']) assert.ok(!forbiddenEnvNames().includes(name), name);
});



const KEY = 'sk-made-up-for-this-check';
const refusedKey = error => error.reason === 'claude_api_key_file_invalid' && !String(error.stack).includes(KEY);

check('the key is taken only from a private file of this user', () => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'kagiroi-sidecar-key-')));
  const file = (name, content, mode) => { const at = path.join(dir, name); fs.writeFileSync(at, content); fs.chmodSync(at, mode); return at; };
  try {
    const good = file('good', KEY + '\n', 0o600);
    readApiKey(good);
    readApiKey(file('read-only', KEY, 0o400));
    fs.symlinkSync(good, path.join(dir, 'link'));
    fs.mkdirSync(path.join(dir, 'folder'), { mode: 0o700 });
    for (const at of [file('shared', KEY, 0o640), file('others', KEY, 0o604), path.join(dir, 'link'), path.join(dir, 'folder'), path.join(dir, 'missing'),
      path.relative(process.cwd(), good), file('empty', '', 0o600), file('short', 'sk-ant', 0o600), file('two', KEY + '\n' + KEY + '\n', 0o600),
      file('spaced', KEY + ' ', 0o600), file('quoted', '"' + KEY + '"', 0o600), file('long', 'k'.repeat(2000), 0o600), undefined])
      assert.throws(() => readApiKey(at), refusedKey, String(at));
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

// The program itself, with a stand-in for the binary that records what it was given, and
// one for the SDK whose errors hold the key.
check('the key reaches the binary alone and nothing this program writes', () => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'kagiroi-sidecar-run-')));
  try {
    const at = name => path.join(dir, name);
    for (const name of ['home', 'tmp', 'copy/src', 'node_modules/@anthropic-ai/claude-agent-sdk', 'node_modules/zod']) fs.mkdirSync(at(name), { recursive: true });
    fs.copyFileSync(new URL('./sidecar.mjs', import.meta.url), at('sidecar.mjs'));
    fs.writeFileSync(at('node_modules/zod/package.json'), '{"name":"zod","type":"module","main":"index.js"}');
    fs.writeFileSync(at('node_modules/zod/index.js'), 'export const z = new Proxy(function () {}, { get: () => z, apply: () => z });\n');
    fs.writeFileSync(at('node_modules/@anthropic-ai/claude-agent-sdk/package.json'), '{"name":"@anthropic-ai/claude-agent-sdk","type":"module","main":"index.js"}');
    fs.writeFileSync(at('node_modules/@anthropic-ai/claude-agent-sdk/index.js'), `export const tool = () => ({}), createSdkMcpServer = () => ({});
export function query({ options }) {
  // The key starts just before the length messages are cut at.
  const failed = () => Promise.reject(new Error('x'.repeat(190) + options.env.ANTHROPIC_API_KEY));
  return { initializationResult: failed, accountInfo: failed, supportedModels: failed, interrupt: failed, close() {}, [Symbol.asyncIterator]: () => ({ next: failed }) };
}
`);
    const claude = auth => { fs.writeFileSync(at('claude'), `#!/bin/sh\nprintf '%s\\n' "$*" >> '${at('argv')}'\nenv > '${at('env')}'\nls -A "$HOME" > '${at('home-files')}'\necho '${JSON.stringify(auth)}'\n`, { mode: 0o700 }); fs.chmodSync(at('claude'), 0o700); };
    fs.writeFileSync(at('key'), KEY + '\n', { mode: 0o600 });
    fs.writeFileSync(at('request.json'), JSON.stringify({ schema: 'kagiroi.claude_sidecar.request.v1', claude_executable: at('claude'), api_key_file: at('key'), workspace: at('copy'), cwd: at('tmp'),
      model: 'claude-test-model', effort: 'low', prompt: 'p', system_prompt: 's', last_message: at('last'), path_scope: ['src'] }));
    fs.writeFileSync(at('consult.json'), JSON.stringify({ schema: 'kagiroi.claude_consult.v1', claude_executable: at('claude'), api_key_file: at('key'),
      expected: 'a'.repeat(64), observed: null, deadline_ms: Date.now() + 60000 }));
    const env = { HOME: at('home'), USER: 'tester', LOGNAME: 'tester', PATH: '/usr/bin:/bin', LANG: 'C', TMPDIR: at('tmp') };
    const start = args => {
      const done = spawnSync(process.execPath, [at('sidecar.mjs'), ...args], { env, cwd: at('tmp'), encoding: 'utf8', timeout: 60000 });
      assert.ok(!(done.stdout + done.stderr).includes('sk-ant'), done.stdout + done.stderr);
      return done.stdout;
    };
    const modes = [['run', at('request.json')], ['models', at('claude'), at('key')], ['consult', at('consult.json')]];
    // On the key: the binary has it, in a home of its own that is gone afterwards.
    claude({ loggedIn: true, authMethod: 'api_key', apiProvider: 'firstParty', apiKeySource: 'ANTHROPIC_API_KEY' });
    for (const args of modes) {
      const answer = start(args);
      if (args[0] !== 'consult') assert.ok(answer.includes('x'.repeat(190) + '[api key]'), answer);
      const given = Object.fromEntries(fs.readFileSync(at('env'), 'utf8').trim().split('\n').map(line => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)]));
      assert.equal(given.ANTHROPIC_API_KEY, KEY);
      assert.ok(given.HOME.startsWith(at('tmp') + '/claude-home-') && given.CLAUDE_CONFIG_DIR === given.HOME + '/.claude', given.HOME);
      const names = ['ANTHROPIC_API_KEY', 'CLAUDE_CONFIG_DIR', 'DISABLE_AUTOUPDATER', 'HOME', 'LANG', 'LOGNAME', 'PATH', 'TMPDIR', 'USER'];
      assert.deepEqual(Object.keys(given).filter(name => !['PWD', 'OLDPWD', 'SHLVL', '_', '__CF_USER_TEXT_ENCODING'].includes(name)).sort(), names);
      assert.equal(fs.readFileSync(at('home-files'), 'utf8'), '');
      assert.deepEqual(fs.readdirSync(at('tmp')), []);
    }
    assert.ok(!fs.readFileSync(at('argv'), 'utf8').includes('sk-ant'));
    // On a login instead: refused before anything is sent.
    claude({ loggedIn: true, authMethod: 'claude.ai', apiProvider: 'firstParty', subscriptionType: 'some-plan' });
    for (const args of modes) assert.ok(start(args).includes('"provider_api_key_not_used"'), args[0]);
    // A key file others can read: the binary is not started at all.
    fs.chmodSync(at('key'), 0o644);
    fs.rmSync(at('argv'));
    for (const args of modes) assert.ok(start(args).includes('"claude_api_key_file_invalid"'), args[0]);
    assert.ok(!fs.existsSync(at('argv')));
    // A key in this program's own environment is not taken, and not named with its value.
    env.ANTHROPIC_API_KEY = KEY;
    fs.chmodSync(at('key'), 0o600);
    for (const args of modes.slice(0, 2)) assert.ok(start(args).includes('"sidecar_environment_not_fixed"'), args[0]);
    start(modes[2]);
    assert.ok(!fs.existsSync(at('argv')));
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

// Try the actual SDK permission handler for built-ins and the editor adapter's
// MCP names. The consultation exposes no tool server, even for reads.
check('consultation denies all tools', async () => {
  let denials = 0;
  const advisor = consultationOptions(() => denials++);
  assert.deepEqual(advisor.tools, []);
  assert.deepEqual(advisor.mcpServers, {});
  for (const tool of ['Bash', 'Read', 'Write', 'Edit', 'mcp__kagiroi__read_file',
                      'mcp__kagiroi__write_file', 'mcp__kagiroi__delete_file']) {
    assert.equal((await advisor.canUseTool(tool, { path: '/tmp/unavailable' })).behavior, 'deny');
  }
  assert.equal(denials, 7);
});

chain.then(() => { console.log('sidecar checks passed: ' + checks); }, error => { console.error(error); process.exit(1); });
