// Kagiroi Claude sidecar (Issue #180): the one fixed, host-owned program between the
// Task runtime and the Claude Agent SDK. The runtime starts it under its process-tree
// supervisor with a complete, fixed environment; it starts the already installed Claude
// Code binary through the SDK and gives the model no tool except the six Task tools
// defined here, which run inside this process and only reach the Task's isolated copy.
//
// Boundary:
// - API key: the user's own Claude API key, from a private file the request names (its
//   path, never its value). This program reads it right before it starts the binary and
//   gives it to that one child as ANTHROPIC_API_KEY; it is in no argument, frame, answer
//   or file this program writes. The binary gets an empty home of its own, so it finds no
//   login of the user's, and the run stops when it reports any other source than the key.
//   With a provider or key variable already in its environment this program does not start.
// - Tools: no built-in tool, no user or project settings, no slash command, no auto
//   memory. Every tool call is decided here: the six Task tools are allowed, anything
//   else is denied. Reads stay inside the copy; writes stay inside the request's
//   path scope; no symlink is followed; `.git` is out of reach.
// - Output: one JSON frame per line on stdout (protocol kagiroi.claude_sidecar.v1).
//   Account values (email, organization, plan) are never written.
//
// Usage:
//   node sidecar.mjs run <request.json>
//   node sidecar.mjs models <claude executable> <API key file>
//
// Every result is diagnostic: nothing here grants approval, acceptance or release proof.
import { spawn, execFile } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';

const PROTOCOL = 'kagiroi.claude_sidecar.v1';
const REQUEST_SCHEMA = 'kagiroi.claude_sidecar.request.v1';
const MODELS_SCHEMA = 'kagiroi.claude_sidecar.models.v1';
const SERVER = 'kagiroi';
const TOOL_NAMES = ['read_file', 'list_files', 'search', 'edit_file', 'write_file', 'delete_file'];
const ALLOWED_TOOLS = new Set(TOOL_NAMES.map(name => `mcp__${SERVER}__${name}`));
// What the binary gets of this program's environment. `binaryEnv` adds the rest.
const ENV_NAMES = ['USER', 'LOGNAME', 'PATH', 'LANG', 'TMPDIR'];
// A variable of this shape would let the binary use another key, a token or another
// provider than the key file names. The run does not start with one present.
const FORBIDDEN_ENV = /^(ANTHROPIC_|CLAUDE_CODE_USE_|CLAUDE_CONFIG_DIR$|CLAUDE_CODE_OAUTH|AWS_|GOOGLE_|VERTEX|BEDROCK|AZURE_|OPENAI_)|(_API_KEY|_AUTH_TOKEN|_ACCESS_TOKEN|_BASE_URL)$/;
const REQUIRED_AUTH_METHOD = 'api_key';
const REQUIRED_KEY_SOURCE = 'ANTHROPIC_API_KEY';
const REQUIRED_PROVIDER = 'firstParty';
const EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'];

// Bounds of one run. The request may lower them, never raise them.
const LIMITS = {
  max_turns: 200, max_tool_calls: 600, max_file_bytes: 2 * 1024 * 1024, max_read_reply_bytes: 256 * 1024,
  max_write_bytes: 1024 * 1024, max_total_write_bytes: 16 * 1024 * 1024, max_list_entries: 1000,
  max_search_results: 200, max_search_files: 20000, max_frame_text: 4000, max_stream_bytes: 2 * 1024 * 1024,
};

// The key this program read. No text leaves this program with it, whatever a library or
// the binary put into a message: every write below goes through `withoutKey`.
let key = null;
const withoutKey = text => (key ? String(text).split(key).join('[api key]') : String(text));

let seq = 0;
let streamed = 0;
const pause = new Int32Array(new SharedArrayBuffer(4));
function emit(type, fields, essential) {
  const line = Buffer.from(withoutKey(JSON.stringify(Object.assign({ v: 1, seq: seq++, type }, fields || {}))) + '\n', 'utf8');
  // Display frames stop at the stream bound (in bytes); the frames the runtime decides on are always written.
  if (!essential && streamed + line.length > LIMITS.max_stream_bytes) return;
  streamed += line.length;
  // A pipe that is full for a moment is waited for, so no frame is lost; a reader that is
  // gone ends the attempt (the supervisor ends the run).
  for (let offset = 0, tries = 0; offset < line.length && tries < 400;) {
    try {
      const written = fs.writeSync(1, line, offset);
      if (written > 0) offset += written; else tries++;
    } catch (error) {
      if (error && error.code === 'EAGAIN') { tries++; Atomics.wait(pause, 0, 0, 5); continue; }
      return;
    }
  }
}
// Without the key first: a cut through the key would leave a part of it that no later look finds.
const bounded = (value, max) => { const s = withoutKey(value == null ? '' : value); return s.length <= max ? s : s.slice(0, max) + '…'; };
const identifier = value => (typeof value === 'string' && /^[A-Za-z0-9_.:\/ -]{1,80}$/.test(value) ? value : null);

// Reads the user's API key: a regular file of this user that nobody else can read, one
// line of the characters keys are made of (so a JSON text holds it as it is).
function readApiKey(file) {
  let bytes;
  try {
    const stat = fs.lstatSync(file);
    if (!path.isAbsolute(file) || !stat.isFile() || stat.uid !== process.getuid() || (stat.mode & 0o077) !== 0) throw new Error('not private');
    bytes = readNoFollow(file, 1024);
  } catch (_) { throw new Refused('claude_api_key_file_invalid'); }
  const text = bytes.toString('latin1').replace(/\r?\n$/, '');
  if (!/^[A-Za-z0-9_-]{20,512}$/.test(text)) throw new Refused('claude_api_key_file_invalid');
  key = text;
}

// The whole environment of the binary, and the only place the key is passed on. Its home
// and settings directory are `home`, new and empty: with the user's own home it could
// find a claude.ai login, which this program must not use for anyone.
function binaryEnv(home) {
  const env = {};
  for (const name of ENV_NAMES) if (typeof process.env[name] === 'string') env[name] = process.env[name];
  env.HOME = home;
  env.CLAUDE_CONFIG_DIR = path.join(home, '.claude');
  // The binary is the pinned one: it does not update (and prune) itself during a run.
  env.DISABLE_AUTOUPDATER = '1';
  env.ANTHROPIC_API_KEY = key;
  return env;
}
// In the Task's temporary directory, for this user only; removed when the binary is gone.
function privateHome() {
  const home = fs.mkdtempSync(path.join(fs.realpathSync(process.env.TMPDIR || '/tmp'), 'claude-home-'));
  process.on('exit', () => { try { fs.rmSync(home, { recursive: true, force: true }); } catch (_) { /* the Task's directory goes with the Task */ } });
  return home;
}
function forbiddenEnvNames() { return Object.keys(process.env).filter(name => FORBIDDEN_ENV.test(name)).sort(); }

// ---- the Task's isolated copy ------------------------------------------------------

class Refused extends Error { constructor(reason) { super(reason); this.reason = reason; } }

class Copy {
  constructor(root, scope, limits) {
    this.root = root; this.scope = scope; this.limits = limits;
    this.calls = 0; this.written = 0; this.changed = new Set();
  }
  // A path inside the copy: relative, normal, no `.git`, and no symlink at any component.
  locate(rel, allowRoot) {
    if (typeof rel !== 'string' || rel.length === 0 || rel.length > 1024 || rel.includes('\0') || rel.includes('\\')) throw new Refused('path_invalid');
    if (allowRoot && (rel === '.' || rel === './')) return { rel: '', abs: this.root, stat: fs.lstatSync(this.root) };
    if (rel.startsWith('/')) throw new Refused('path_must_be_relative_to_the_copy');
    const parts = rel.replace(/\/+$/, '').split('/');
    if (parts.some(part => part === '' || part === '.' || part === '..')) throw new Refused('path_outside_the_copy');
    if (parts[0] === '.git') throw new Refused('path_git_internal');
    let current = this.root, stat = null;
    for (let i = 0; i < parts.length; i++) {
      current = path.join(current, parts[i]);
      try { stat = fs.lstatSync(current); } catch (error) {
        if (error.code === 'ENOENT') { stat = null; if (i < parts.length - 1) return { rel: parts.join('/'), abs: path.join(this.root, ...parts), stat: null, missingParent: true }; break; }
        throw new Refused('path_unreadable');
      }
      if (stat.isSymbolicLink()) throw new Refused('path_has_symlink');
      if (i < parts.length - 1 && !stat.isDirectory()) throw new Refused('path_parent_not_directory');
    }
    return { rel: parts.join('/'), abs: current, stat };
  }
  inScope(rel) { return this.scope.some(entry => rel === entry || rel.startsWith(entry + '/')); }
  writable(rel) {
    const at = this.locate(rel, false);
    if (!/^[\x20-\x7e]+$/.test(at.rel)) throw new Refused('path_not_plain_ascii');
    if (!this.inScope(at.rel)) throw new Refused('path_outside_change_scope');
    if (at.stat && !at.stat.isFile()) throw new Refused('path_not_regular_file');
    return at;
  }
  text(at) {
    if (!at.stat) throw new Refused('file_not_found');
    if (!at.stat.isFile()) throw new Refused('path_not_regular_file');
    if (at.stat.size > this.limits.max_file_bytes) throw new Refused('file_too_large');
    const bytes = readNoFollow(at.abs, this.limits.max_file_bytes);
    if (bytes.includes(0)) throw new Refused('file_not_text');
    try { return new TextDecoder('utf-8', { fatal: true }).decode(bytes); } catch (_) { throw new Refused('file_not_text'); }
  }
  // A write is whole or it did not happen: the content goes to a new file beside the
  // target, every byte is confirmed, and only then does it take the target's name. A short
  // or failed write leaves the target as it was and is refused, never counted.
  store(at, content, mode) {
    const bytes = Buffer.from(content, 'utf8');
    if (bytes.includes(0)) throw new Refused('content_not_text');
    if (bytes.length > this.limits.max_write_bytes) throw new Refused('content_too_large');
    if (this.written + bytes.length > this.limits.max_total_write_bytes) throw new Refused('write_budget_exhausted');
    if (at.missingParent || !at.stat) this.parents(at.rel);
    const staged = path.join(path.dirname(at.abs), `.kagiroi-write-${process.pid}-${this.staged = (this.staged || 0) + 1}.tmp`);
    const flags = fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_NOFOLLOW;
    // Only a file this call created is ever cleaned up. The name may already be taken (the
    // create then fails and nothing is written); what holds it is not this call's to remove.
    let fd = null, ownsStaged = false;
    try {
      fd = fs.openSync(staged, flags, 0o600);
      ownsStaged = true;
      for (let offset = 0; offset < bytes.length;) {
        const written = fs.writeSync(fd, bytes, offset, bytes.length - offset);
        if (!(written > 0)) throw new Refused('write_incomplete');
        offset += written;
      }
      // The mode asked for (an existing file keeps its own), whatever this process's umask is.
      fs.fchmodSync(fd, mode === undefined ? 0o644 : mode & 0o777);
      fs.fsyncSync(fd);
      fs.closeSync(fd); fd = null;
      if (fs.lstatSync(staged).size !== bytes.length) throw new Refused('write_incomplete');
      fs.renameSync(staged, at.abs);
    } catch (error) {
      if (fd !== null) { try { fs.closeSync(fd); } catch (_) { /* nothing more to do */ } }
      if (ownsStaged) { try { fs.unlinkSync(staged); } catch (_) { /* already in place */ } }
      if (error instanceof Refused) throw error;
      throw new Refused('write_failed:' + bounded(error && error.code || 'error', 40));
    }
    this.written += bytes.length; this.changed.add(at.rel);
    return bytes.length;
  }
  // Missing directories of a new file, created one by one inside the copy.
  parents(rel) {
    const parts = rel.split('/').slice(0, -1);
    let current = this.root;
    for (const part of parts) {
      current = path.join(current, part);
      let stat = null;
      try { stat = fs.lstatSync(current); } catch (error) { if (error.code !== 'ENOENT') throw new Refused('path_unreadable'); }
      if (!stat) { fs.mkdirSync(current, { mode: 0o755 }); fs.chmodSync(current, 0o755); continue; }
      if (stat.isSymbolicLink()) throw new Refused('path_has_symlink');
      if (!stat.isDirectory()) throw new Refused('path_parent_not_directory');
    }
  }
  // Files and directories under a directory: each directory's entries in name order, then
  // its subdirectories. `.git` and symlinks are skipped.
  *walk(start, relStart, budget) {
    const stack = [[start, relStart]];
    while (stack.length) {
      const [dir, rel] = stack.pop();
      let names;
      try { names = fs.readdirSync(dir).sort(); } catch (_) { continue; }
      const below = [];
      for (const name of names) {
        if (rel === '' && name === '.git') continue;
        const abs = path.join(dir, name), child = rel ? rel + '/' + name : name;
        let stat;
        try { stat = fs.lstatSync(abs); } catch (_) { continue; }
        if (budget.left-- <= 0) return;
        if (stat.isDirectory()) { yield { rel: child, abs, stat, dir: true }; below.push([abs, child]); }
        else if (stat.isFile()) yield { rel: child, abs, stat, dir: false };
      }
      for (let i = below.length - 1; i >= 0; i--) stack.push(below[i]);
    }
  }
}

function readNoFollow(abs, max) {
  const fd = fs.openSync(abs, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW);
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile()) throw new Refused('path_not_regular_file');
    if (stat.size > max) throw new Refused('file_too_large');
    const bytes = Buffer.alloc(stat.size);
    let read = 0;
    while (read < bytes.length) { const n = fs.readSync(fd, bytes, read, bytes.length - read, read); if (n <= 0) break; read += n; }
    return bytes.subarray(0, read);
  } finally { fs.closeSync(fd); }
}

// The lines of one file a pattern matches. A pattern that backtracks without end would
// hold this program's only thread (no stop, no final frame), so the matching runs under a
// time limit the pattern cannot outlast and is refused when it reaches it.
const MATCH = new vm.Script('(() => { const e = new RegExp(source, flags); const out = []; for (let i = 0; i < lines.length && out.length < room; i++) { if (e.test(lines[i].length > 2000 ? lines[i].slice(0, 2000) : lines[i])) out.push(i); } return out; })()');
const MATCH_CONTEXT = vm.createContext({ lines: null, source: '', flags: '', room: 0 });
function matchingLines(lines, source, flags, room, timeoutMs) {
  Object.assign(MATCH_CONTEXT, { lines, source, flags, room });
  try { return Array.from(MATCH.runInContext(MATCH_CONTEXT, { timeout: timeoutMs })); } catch (error) {
    if (error && error.code === 'ERR_SCRIPT_EXECUTION_TIMEOUT') throw new Refused('pattern_too_slow');
    throw error;
  } finally { MATCH_CONTEXT.lines = null; }
}

function taskTools(copy, z) {
  const reply = text => ({ content: [{ type: 'text', text }] });
  // One frame per call; a refusal is told to the model as the tool's error, with its reason.
  const guarded = (name, run) => async args => {
    const shown = { tool: name, path: bounded(args && args.path, 300) || null };
    if (copy.calls++ >= copy.limits.max_tool_calls) {
      emit('tool', Object.assign(shown, { outcome: 'refused', reason: 'tool_budget_exhausted' }), copy.calls <= copy.limits.max_tool_calls + 8);
      return { content: [{ type: 'text', text: 'refused: tool_budget_exhausted' }], isError: true };
    }
    try {
      const done = run(args || {});
      emit('tool', Object.assign(shown, { outcome: 'ok' }, done.frame || {}), true);
      return reply(done.text);
    } catch (error) {
      const reason = error instanceof Refused ? error.reason : 'tool_failed:' + bounded(error && error.code || 'error', 40);
      emit('tool', Object.assign(shown, { outcome: 'refused', reason }), true);
      return { content: [{ type: 'text', text: 'refused: ' + reason }], isError: true };
    }
  };
  return [
    ['read_file', 'Read a text file of the repository copy. `path` is relative to the copy root. Returns numbered lines (`N<tab>text`); the numbers are not part of the file. Use `offset` (first line, from 1) and `limit` (lines) for long files.',
      { path: z.string(), offset: z.number().int().min(1).optional(), limit: z.number().int().min(1).max(5000).optional() },
      args => {
        const lines = copy.text(copy.locate(args.path, false)).split('\n');
        if (lines.length && lines[lines.length - 1] === '') lines.pop();
        const first = Math.min(args.offset || 1, Math.max(lines.length, 1));
        let out = '', last = first - 1;
        for (let i = first; i <= lines.length && i < first + (args.limit || 2000); i++) {
          const row = i + '\t' + lines[i - 1] + '\n';
          if (out.length + row.length > copy.limits.max_read_reply_bytes) break;
          out += row; last = i;
        }
        if (!out && lines.length) {
          // The first line asked for does not fit in one reply: its beginning, said as such.
          const room = Math.max(1, Math.floor(copy.limits.max_read_reply_bytes / 4));
          return { text: `${first}\t${lines[first - 1].slice(0, room)}\n[line ${first} of ${lines.length} is ${lines[first - 1].length} characters long; only its first ${room} are shown. The file is not empty.]`,
            frame: { lines: 1, of: lines.length, truncated_line: true } };
        }
        const note = last < lines.length ? `\n[lines ${first}-${last} of ${lines.length}; read on with offset ${last + 1}]` : '';
        return { text: (out || '[empty file]') + note, frame: { lines: last - first + 1, of: lines.length } };
      }],
    ['list_files', 'List files and directories of the repository copy. `path` is a directory relative to the copy root (default: the root). Directories end with `/`. Set `recursive` to list everything below.',
      { path: z.string().optional(), recursive: z.boolean().optional() },
      args => {
        const at = copy.locate(args.path || '.', true);
        if (!at.stat || !at.stat.isDirectory()) throw new Refused('path_not_directory');
        const rows = [], budget = { left: copy.limits.max_search_files };
        if (args.recursive) {
          for (const entry of copy.walk(at.abs, at.rel, budget)) { if (rows.length >= copy.limits.max_list_entries) break; rows.push(entry.rel + (entry.dir ? '/' : '')); }
        } else {
          for (const name of fs.readdirSync(at.abs).sort()) {
            if (at.rel === '' && name === '.git') continue;
            let stat; try { stat = fs.lstatSync(path.join(at.abs, name)); } catch (_) { continue; }
            if (!stat.isDirectory() && !stat.isFile()) continue;
            if (rows.length >= copy.limits.max_list_entries) break;
            rows.push((at.rel ? at.rel + '/' : '') + name + (stat.isDirectory() ? '/' : ''));
          }
        }
        const more = rows.length >= copy.limits.max_list_entries ? `\n[stopped at ${rows.length} entries; list a narrower directory]` : '';
        return { text: (rows.join('\n') || '[empty directory]') + more, frame: { entries: rows.length } };
      }],
    ['search', 'Search the text files of the repository copy line by line. `pattern` is a JavaScript regular expression (set `literal` to search the exact text). `path` narrows the search to a file or directory. Returns `path:line: text`.',
      { pattern: z.string().min(1).max(400), path: z.string().optional(), literal: z.boolean().optional(), case_insensitive: z.boolean().optional(), max_results: z.number().int().min(1).max(500).optional() },
      args => {
        const source = args.literal ? args.pattern.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') : args.pattern;
        const flags = args.case_insensitive ? 'i' : '';
        try { new RegExp(source, flags); } catch (_) { throw new Refused('pattern_invalid'); }
        const at = copy.locate(args.path || '.', true);
        if (!at.stat) throw new Refused('file_not_found');
        const cap = Math.min(args.max_results || copy.limits.max_search_results, 500);
        const files = at.stat.isDirectory() ? copy.walk(at.abs, at.rel, { left: copy.limits.max_search_files }) : [{ rel: at.rel, abs: at.abs, stat: at.stat, dir: false }];
        const rows = [];
        let scanned = 0;
        const until = Date.now() + 20000;
        for (const entry of files) {
          if (entry.dir || entry.stat.size > copy.limits.max_file_bytes) continue;
          if (rows.length >= cap || Date.now() > until) break;
          let bytes;
          try { bytes = readNoFollow(entry.abs, copy.limits.max_file_bytes); } catch (_) { continue; }
          if (bytes.subarray(0, 8192).includes(0)) continue;
          scanned++;
          const lines = bytes.toString('utf8').split('\n');
          for (const i of matchingLines(lines, source, flags, cap - rows.length, Math.min(2000, Math.max(1, until - Date.now())))) {
            const line = lines[i].length > 2000 ? lines[i].slice(0, 2000) : lines[i];
            rows.push(`${entry.rel}:${i + 1}: ${line.length > 300 ? line.slice(0, 300) + '…' : line}`);
          }
        }
        const more = rows.length >= cap ? `\n[stopped at ${cap} matches; narrow the pattern or the path]` : '';
        return { text: (rows.join('\n') || '[no match]') + more, frame: { matches: rows.length, files: scanned } };
      }],
    ['edit_file', 'Replace exact text in a file of the repository copy. `old_string` must occur exactly once (or set `replace_all`). Only files inside the change scope can be edited.',
      { path: z.string(), old_string: z.string().min(1), new_string: z.string(), replace_all: z.boolean().optional() },
      args => {
        const at = copy.writable(args.path);
        const before = copy.text(at);
        const count = before.split(args.old_string).length - 1;
        if (count === 0) throw new Refused('old_string_not_found');
        if (count > 1 && !args.replace_all) throw new Refused('old_string_not_unique');
        if (args.old_string === args.new_string) throw new Refused('edit_changes_nothing');
        // Known before the result is built: a replacement that cannot be stored is not assembled.
        if (before.length + (args.replace_all ? count : 1) * (args.new_string.length - args.old_string.length) > copy.limits.max_write_bytes) throw new Refused('content_too_large');
        const after = args.replace_all ? before.split(args.old_string).join(args.new_string) : before.replace(args.old_string, () => args.new_string);
        const bytes = copy.store(at, after, at.stat.mode);
        return { text: `edited ${at.rel} (${count} replacement${count === 1 ? '' : 's'})`, frame: { bytes, replacements: count } };
      }],
    ['write_file', 'Create a text file in the repository copy, or replace its whole content. Only paths inside the change scope can be written. Prefer edit_file for a small change to an existing file.',
      { path: z.string(), content: z.string() },
      args => {
        const at = copy.writable(args.path);
        const bytes = copy.store(at, args.content, at.stat ? at.stat.mode : 0o644);
        return { text: `${at.stat ? 'replaced' : 'created'} ${at.rel} (${bytes} bytes)`, frame: { bytes, created: !at.stat } };
      }],
    ['delete_file', 'Delete a file of the repository copy. Only files inside the change scope can be deleted.',
      { path: z.string() },
      args => {
        const at = copy.writable(args.path);
        if (!at.stat) throw new Refused('file_not_found');
        fs.unlinkSync(at.abs);
        copy.changed.add(at.rel);
        return { text: `deleted ${at.rel}`, frame: { deleted: true } };
      }],
  ].map(([name, description, shape, run]) => ({ name, description, shape, handler: guarded(name, run) }));
}

// ---- the provider ------------------------------------------------------------------

// Which credential the binary itself says it uses. Only the four facts the run decides on
// are kept; the account's own values are never read into a frame.
function authStatus(executable, env) {
  return new Promise(resolve => {
    execFile(executable, ['auth', 'status'], { env, cwd: '/', timeout: 10000, maxBuffer: 256 * 1024 }, (error, stdout) => {
      let seen = null;
      try { seen = JSON.parse(String(stdout || '')); } catch (_) { /* reported as unknown below */ }
      if (!seen || typeof seen !== 'object') return resolve({ known: false, logged_in: false, auth_method: null, api_provider: null, api_key_source: null });
      resolve({ known: true, logged_in: seen.loggedIn === true, auth_method: identifier(seen.authMethod), api_provider: identifier(seen.apiProvider), api_key_source: identifier(seen.apiKeySource) });
    });
  });
}
// Anything but the given key (a claude.ai login, another key, another provider, none) is
// refused as that; an answer that does not say which is unknown, never a wrong credential.
const authRefusal = auth => (!auth.known || !auth.auth_method || !auth.api_provider ? 'provider_auth_status_unknown'
  : !auth.logged_in || auth.auth_method !== REQUIRED_AUTH_METHOD || auth.api_provider !== REQUIRED_PROVIDER || auth.api_key_source !== REQUIRED_KEY_SOURCE
    ? 'provider_api_key_not_used' : null);
// The same for what the running binary says about its account, before anything is sent.
function accountRefusal(account) {
  if (!account || typeof account.apiProvider !== 'string' || typeof account.apiKeySource !== 'string') return 'provider_auth_status_unknown';
  if (account.apiProvider !== REQUIRED_PROVIDER || account.apiKeySource !== REQUIRED_KEY_SOURCE) return 'provider_api_key_not_used';
  if (account.subscriptionType || (account.tokenSource && account.tokenSource !== 'none')) return 'provider_api_key_not_used';
  return null;
}
// The model a run reports, without a context-window suffix such as `[1m]`.
const modelName = value => String(value == null ? '' : value).replace(/\[[^\]]*\]$/, '');

// The conversation input: a queue the SDK reads from; one prompt, then the end.
class Input {
  constructor() { this.items = []; this.waiters = []; this.done = false; }
  push(text) { if (this.done) return; const message = { type: 'user', message: { role: 'user', content: [{ type: 'text', text }] }, parent_tool_use_id: null, session_id: '' }; const waiter = this.waiters.shift(); if (waiter) waiter({ value: message, done: false }); else this.items.push(message); }
  end() { this.done = true; for (const waiter of this.waiters.splice(0)) waiter({ value: undefined, done: true }); }
  [Symbol.asyncIterator]() { return { next: () => (this.items.length ? Promise.resolve({ value: this.items.shift(), done: false }) : this.done ? Promise.resolve({ value: undefined, done: true }) : new Promise(resolve => this.waiters.push(resolve))) }; }
}

const ASSISTANT_ERRORS = {
  authentication_failed: 'provider_auth_failed', rate_limit: 'provider_rate_limited', overloaded: 'provider_overloaded',
  billing_error: 'provider_account_blocked', account_on_hold: 'provider_account_blocked', oauth_org_not_allowed: 'provider_account_blocked',
  verification_required: 'provider_account_blocked', model_not_found: 'provider_model_unavailable', invalid_request: 'provider_request_rejected',
  server_error: 'provider_server_error',
};
// The reason a run is not complete, from everything known when it ends. A result that
// says success is not the end of it: a reader or transport failure after it, a binary
// that exited badly or whose exit was not seen, each make the run a failure. (The SDK
// also throws for a result that is itself an error; that result already names the reason.)
export function finalReason(seen) {
  const reason = seen.failure || seen.stop || classify(seen.result, seen.assistantErrors || []) || (seen.denied ? 'tool_permission_denied' : null);
  if (reason) return reason;
  if (seen.readerError) return 'provider_stream_error_after_result';
  const child = seen.child;
  if (!child || !child.ended) return 'provider_process_exit_unconfirmed';
  if (child.code !== 0 || child.signal !== null) return 'provider_process_exit_abnormal';
  return null;
}

// The typed reason of a run that did not complete, or null. An unknown value is never
// read as success and never as an authentication failure.
export function classify(result, assistantErrors) {
  if (!result) return 'provider_outcome_unknown';
  for (const error of assistantErrors) if (ASSISTANT_ERRORS[error]) return ASSISTANT_ERRORS[error];
  if (result.api_error_status === 429) return 'provider_rate_limited';
  if (result.api_error_status === 529) return 'provider_overloaded';
  if (result.subtype === 'error_max_turns') return 'agent_turn_limit_reached';
  if (result.subtype === 'error_during_execution' && result.terminal_reason === 'aborted_streaming') return 'provider_interrupted';
  if (typeof result.subtype === 'string' && result.subtype.startsWith('error')) return 'provider_run_error';
  if (assistantErrors.length || result.is_error !== false || result.terminal_reason !== 'completed') return 'provider_api_error_unclassified';
  if (Array.isArray(result.permission_denials) && result.permission_denials.length) return 'tool_permission_denied';
  return null;
}

function open(sdk, options, onSpawn) {
  const input = new Input();
  const query = sdk.query({ prompt: input, options: Object.assign({
    permissionMode: 'default', settingSources: [], strictMcpConfig: true, tools: [], persistSession: false,
    // No auto memory, no slash commands or skills: the conversation and the Task tools only.
    extraArgs: { restricted: null, 'disable-slash-commands': null },
    stderr: () => {},
    // This program starts the binary itself, so what was started is on the record.
    spawnClaudeCodeProcess: o => {
      const child = spawn(o.command, o.args, { cwd: o.cwd, env: o.env, stdio: ['pipe', 'pipe', 'pipe'], signal: o.signal });
      child.stderr.on('data', () => {});
      if (onSpawn) onSpawn(o, child);
      return child;
    },
  }, options) });
  return { input, query };
}

// The binary this program started is gone before the program ends: it is waited for, then killed.
async function gone(child) {
  const alive = () => child && child.exitCode === null && child.signalCode === null;
  for (let i = 0; i < 100 && alive(); i++) await new Promise(resolve => setTimeout(resolve, 50));
  if (alive()) { try { child.kill('SIGKILL'); } catch (_) { /* already gone */ } for (let i = 0; i < 40 && alive(); i++) await new Promise(resolve => setTimeout(resolve, 50)); }
  return !alive();
}

async function loadSdk() {
  const sdk = await import('@anthropic-ai/claude-agent-sdk');
  const zod = await import('zod');
  return { sdk, z: zod.z || zod };
}

async function models(executable, keyFile) {
  const out = { schema: MODELS_SCHEMA, protocol: PROTOCOL, available: false, role: 'diagnostic', acceptance_eligible: false, release_proof: false };
  const finish = () => { fs.writeSync(1, withoutKey(JSON.stringify(out)) + '\n'); process.exit(0); };
  const forbidden = forbiddenEnvNames();
  if (forbidden.length) { out.reason = 'sidecar_environment_not_fixed'; out.environment_names = forbidden; return finish(); }
  try { readApiKey(keyFile); } catch (error) { out.reason = error.reason; return finish(); }
  const env = binaryEnv(privateHome());
  out.auth = await authStatus(executable, env);
  out.reason = authRefusal(out.auth);
  if (out.reason) return finish();
  const { sdk } = await loadSdk();
  let child = null;
  const { input, query } = open(sdk, { pathToClaudeCodeExecutable: executable, cwd: '/', env }, (o, spawned) => { child = spawned; });
  try {
    const init = await query.initializationResult();
    out.claude_code_version = identifier(init && init.claude_code_version);
    const account = await query.accountInfo();
    out.api_provider = identifier(account && account.apiProvider);
    out.models = (await query.supportedModels()).slice(0, 128).map(model => ({
      value: bounded(model.value, 64), resolved: bounded(model.resolvedModel || model.value, 64), name: bounded(model.displayName, 64),
      description: bounded(model.description, 200),
      efforts: model.supportsEffort ? (model.supportedEffortLevels || []).filter(level => EFFORTS.includes(level)) : [],
    }));
    out.reason = accountRefusal(account) || (out.models.length ? null : 'provider_model_catalog_empty');
    out.available = !out.reason;
  } catch (error) { out.reason = 'provider_model_catalog_unavailable'; out.detail = bounded(error && error.message, 200); }
  input.end();
  try { query.close(); } catch (_) { /* already closed */ }
  await gone(child);
  finish();
}

async function run(requestPath) {
  let finished = false, child = null;
  const end = (outcome, reason, extra) => {
    if (finished) return; finished = true;
    emit('finished', Object.assign({ outcome, reason: reason || null }, extra || {}), true);
    process.exit(outcome === 'completed' ? 0 : outcome === 'stopped' ? 143 : 1);
  };
  // A stop takes the binary this program started with it; the supervisor reaps the rest.
  for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP']) process.on(signal, () => { if (child) { try { child.kill('SIGKILL'); } catch (_) { /* already gone */ } } end('stopped', 'sidecar_signalled'); });
  emit('started', { protocol: PROTOCOL, node: process.version, role: 'diagnostic', acceptance_eligible: false, release_proof: false }, true);

  let request;
  try { request = JSON.parse(fs.readFileSync(requestPath, 'utf8')); } catch (_) { return end('failed', 'sidecar_request_unreadable'); }
  const text = (value, max) => typeof value === 'string' && value.length > 0 && value.length <= max;
  if (!request || request.schema !== REQUEST_SCHEMA || !text(request.claude_executable, 1024) || !text(request.api_key_file, 1024) || !text(request.workspace, 1024) || !text(request.cwd, 1024)
    || !text(request.model, 64) || !EFFORTS.includes(request.effort) || !text(request.prompt, 200000) || !text(request.system_prompt, 600000)
    || !text(request.last_message, 1024) || !Array.isArray(request.path_scope) || !request.path_scope.length || request.path_scope.length > 32
    || request.path_scope.some(entry => !text(entry, 1024) || entry.startsWith('/') || entry.split('/').some(part => part === '' || part === '.' || part === '..'))) {
    return end('failed', 'sidecar_request_invalid');
  }
  const limits = Object.assign({}, LIMITS);
  for (const [name, value] of Object.entries(request.limits || {})) if (Number.isInteger(value) && value > 0 && name in LIMITS) limits[name] = Math.min(value, LIMITS[name]);
  let root;
  try { root = fs.realpathSync(request.workspace); } catch (_) { return end('failed', 'sidecar_workspace_unavailable'); }
  if (root !== request.workspace || !fs.statSync(root).isDirectory()) return end('failed', 'sidecar_workspace_not_canonical');

  const forbidden = forbiddenEnvNames();
  emit('environment', { names: Object.keys(process.env).sort().map(name => bounded(name, 64)).slice(0, 64), forbidden }, true);
  if (forbidden.length) return end('failed', 'sidecar_environment_not_fixed');
  try { readApiKey(request.api_key_file); } catch (error) { return end('failed', error.reason); }
  const env = binaryEnv(privateHome());

  // 1. The credential, before anything is sent: the given key and no login, first party.
  const auth = await authStatus(request.claude_executable, env);
  emit('auth', Object.assign({ required_auth_method: REQUIRED_AUTH_METHOD, required_provider: REQUIRED_PROVIDER, api_key: 'own_key_file', provider_fallback: 'none' }, auth), true);
  const refused = authRefusal(auth);
  if (refused) return end('failed', refused);

  let loaded;
  try { loaded = await loadSdk(); } catch (error) { return end('failed', 'sidecar_dependencies_unavailable', { detail: bounded(error && error.message, 200) }); }
  const { sdk, z } = loaded;
  const copy = new Copy(root, request.path_scope, limits);
  const server = sdk.createSdkMcpServer({ name: SERVER, version: '1', tools: taskTools(copy, z).map(tool => sdk.tool(tool.name, tool.description, tool.shape, tool.handler)) });

  let denied = 0, allowed = 0;
  const { input, query } = open(sdk, {
    pathToClaudeCodeExecutable: request.claude_executable, cwd: request.cwd, env, model: request.model, effort: request.effort,
    maxTurns: limits.max_turns, systemPrompt: request.system_prompt, mcpServers: { [SERVER]: server },
    // Every tool call is decided here and nowhere else.
    canUseTool: async (toolName, toolInput) => {
      if (ALLOWED_TOOLS.has(toolName)) { allowed++; return { behavior: 'allow', updatedInput: toolInput }; }
      denied++;
      emit('permission', { tool: bounded(toolName, 80), answer: 'deny', reason: 'not_a_task_tool' }, true);
      return { behavior: 'deny', message: 'kagiroi: only the Task tools are available in this run' };
    },
  }, (o, spawned) => {
    child = spawned;
    // Option names only: values may hold the prompt.
    emit('spawn', { binary: path.basename(o.command), options: o.args.filter(arg => String(arg).startsWith('--')).map(arg => bounded(String(arg).split('=')[0], 60)).slice(0, 64),
      env_names: Object.keys(o.env || {}).filter(name => o.env[name] !== undefined).sort() }, true);
  });

  const assistantErrors = [];
  const expected = new Set([modelName(request.model)]);
  let result = null, stop = null, lastText = '';
  const stopWith = reason => { if (!stop) { stop = reason; input.end(); query.interrupt().catch(() => {}); } };
  const reading = (async () => {
    for await (const message of query) {
      if (message.type === 'system' && message.subtype === 'init') {
        const tools = Array.isArray(message.tools) ? message.tools : [];
        emit('init', { claude_code_version: identifier(message.claude_code_version), model: bounded(message.model, 64), api_key_source: identifier(message.apiKeySource),
          permission_mode: identifier(message.permissionMode), tools: tools.map(tool => bounded(tool, 80)).slice(0, 64),
          mcp_servers: (message.mcp_servers || []).map(entry => ({ name: bounded(entry.name, 40), status: identifier(entry.status) })).slice(0, 8),
          slash_commands: (message.slash_commands || []).length, skills: (message.skills || []).length, plugins: (message.plugins || []).length }, true);
        // 3. The binary must be on the given key and expose the Task tools only.
        // (This message arrives once the prompt is with the binary: the checks before the
        // prompt are the key, the account and the environment; these confirm them.)
        if (message.apiKeySource !== REQUIRED_KEY_SOURCE) stopWith('provider_api_key_not_used');
        else if (tools.some(tool => !ALLOWED_TOOLS.has(tool)) || !tools.length) stopWith('provider_tool_exposure_unexpected');
        // 4. The model that runs is the one the request pins: nothing else is accepted in its place.
        else if (!expected.has(modelName(message.model))) stopWith('provider_model_mismatch');
      } else if (message.type === 'assistant') {
        // A provider error's own text is not passed on (it is the provider's wording about the account).
        if (message.error) { assistantErrors.push(String(message.error)); emit('provider_error', { error: bounded(message.error, 60) }, true); continue; }
        for (const block of (message.message && message.message.content) || []) {
          if (block.type === 'text' && block.text) { lastText = block.text; emit('text', { text: bounded(block.text, limits.max_frame_text) }); }
        }
      } else if (message.type === 'result') {
        result = message;
        const usage = message.usage || {};
        emit('result', { subtype: identifier(message.subtype), is_error: message.is_error === true, terminal_reason: identifier(message.terminal_reason),
          stop_reason: identifier(message.stop_reason), api_error_status: Number.isInteger(message.api_error_status) ? message.api_error_status : null,
          num_turns: message.num_turns, duration_ms: message.duration_ms, permission_denials: (message.permission_denials || []).length,
          usage: { input_tokens: usage.input_tokens, output_tokens: usage.output_tokens, cache_creation_input_tokens: usage.cache_creation_input_tokens, cache_read_input_tokens: usage.cache_read_input_tokens },
          // The SDK's own estimate from list prices. What is billed to the key's owner is in the Claude Console.
          list_price_reference_usd: message.total_cost_usd, models: Object.keys(message.modelUsage || {}).map(name => bounded(name, 64)).slice(0, 8) }, true);
        input.end();
      }
    }
  })();
  // Awaited below; a failure before that point must not end the program without its final frame.
  reading.catch(() => {});

  let failure = null, readerError = null;
  try {
    // 2. The model, before the prompt: the provider must offer it with this effort.
    await query.initializationResult();
    const account = await query.accountInfo();
    emit('account', { api_provider: identifier(account && account.apiProvider), subscription_login: typeof (account && account.subscriptionType) === 'string' && account.subscriptionType.length > 0,
      api_key_source: account && account.apiKeySource !== undefined ? identifier(account.apiKeySource) : 'not_reported' }, true);
    failure = accountRefusal(account);
    const offered = failure ? null : (await query.supportedModels()).find(model => model.value === request.model || model.resolvedModel === request.model);
    if (!failure) {
      emit('model', { requested: request.model, effort: request.effort, offered: !!offered, resolved: offered ? bounded(offered.resolvedModel || offered.value, 64) : null }, true);
      if (!offered) failure = 'provider_model_unavailable';
      else if (!offered.supportsEffort || !(offered.supportedEffortLevels || []).includes(request.effort)) failure = 'provider_effort_unavailable';
      else expected.add(modelName(offered.resolvedModel || offered.value));
    }
    if (failure || stop) { input.end(); try { query.close(); } catch (_) { /* already closed */ } }
    else input.push(request.prompt);
    await reading;
  } catch (error) {
    // The SDK also throws for an error result (the frames above already hold what was
    // seen); anything thrown is kept, and after a result that says success it is a failure.
    readerError = error || new Error('reader failed');
    if (!failure) emit('reader_error', { message: bounded(error && error.message, 200), after_result: !!result }, true);
  }
  const ended = await gone(child);
  const reason = finalReason({ failure, stop, result, assistantErrors, denied, readerError,
    child: child ? { ended, code: child.exitCode, signal: child.signalCode } : null });
  try { fs.writeFileSync(request.last_message, bounded(result && typeof result.result === 'string' ? result.result : lastText, 200000), { mode: 0o600 }); } catch (_) { /* the summary is optional */ }
  end(reason ? 'failed' : 'completed', reason, { tool_calls: copy.calls, tool_calls_allowed: allowed, tool_calls_denied: denied, bytes_written: copy.written,
    files_changed: copy.changed.size, child_exit: child ? { code: child.exitCode, signal: child.signalCode, seen: ended } : null });
}

// A fresh SDK conversation. Only the two build-identity observations enter the
// prompt. No Task path, history, human text, or model-supplied command is input.
function consultationOptions(onDenied) {
  return {
    tools: [], mcpServers: {}, strictMcpConfig: true, settingSources: [], plugins: [],
    persistSession: false, maxTurns: 1, maxBudgetUsd: 0.10, enableFileCheckpointing: false,
    canUseTool: async () => {
      onDenied();
      return { behavior: 'deny', message: 'No tools are granted to this adviser.' };
    },
    systemPrompt: 'Diagnose a missing or incorrect build identifier. Reply in JSON with exactly ' +
      'hypothesis, measurement, expected_result, uncertainty. Use at most 120 characters per text. ' +
      'Choose exactly one measurement: read_boot_image_id or read_installed_build_id. No commands.',
  };
}

async function consult(requestPath) {
  const req = JSON.parse(readNoFollow(requestPath, 8192));
  const hash = value => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
  if (req.schema !== 'kagiroi.claude_consult.v1' || !hash(req.expected) ||
      !(req.observed === null || hash(req.observed)) || !Number.isSafeInteger(req.deadline_ms) ||
      forbiddenEnvNames().length) throw new Error('invalid_consult');
  const noSend = reason => fs.writeSync(1, JSON.stringify({ not_sent: reason }) + '\n');
  try { readApiKey(req.api_key_file); } catch (error) { return noSend(error.reason); }
  const env = binaryEnv(privateHome());
  const refusal = authRefusal(await authStatus(req.claude_executable, env));
  if (refusal) return noSend(refusal);
  const { sdk } = await loadSdk();
  let child = null, denied = false, session = null, answer = null;
  const options = consultationOptions(() => { denied = true; });
  const { query, input } = open(sdk, { ...options, pathToClaudeCodeExecutable: req.claude_executable,
    cwd: process.cwd(), env, model: 'claude-haiku-4-5-20251001' }, (_, spawned) => { child = spawned; });
  let sent = false;
  const reading = (async () => {
    for await (const frame of query) {
      if (frame.type === 'system' && frame.subtype === 'init') {
        if (!Array.isArray(frame.tools) || frame.tools.length || (frame.mcp_servers || []).length ||
            (frame.plugins || []).length || frame.apiKeySource !== REQUIRED_KEY_SOURCE ||
            modelName(frame.model) !== modelName('claude-haiku-4-5-20251001')) throw new Error('unexpected_session');
        session = frame.session_id;
      } else if (frame.type === 'assistant' && (frame.error ||
                 (frame.message?.content || []).some(block => block.type === 'tool_use'))) {
        throw new Error('unexpected_assistant_action');
      } else if (frame.type === 'result') {
        if (answer || !session || frame.session_id !== session || classify(frame, []) ||
            typeof frame.result !== 'string' || Buffer.byteLength(frame.result) > 4096) throw new Error('invalid_result');
        const parsed = JSON.parse(frame.result);
        if (!parsed || Object.keys(parsed).sort().join(',') !== 'expected_result,hypothesis,measurement,uncertainty' ||
            !['read_boot_image_id', 'read_installed_build_id'].includes(parsed.measurement) ||
            ![parsed.hypothesis, parsed.expected_result, parsed.uncertainty].every(t =>
              typeof t === 'string' && t.trim() && Buffer.byteLength(t) <= 512)) throw new Error('invalid_advice');
        answer = { ...parsed, session_id: session };
        input.end();
      }
    }
  })();
  reading.catch(() => {});
  try {
    await query.initializationResult();
    const auth = accountRefusal(await query.accountInfo());
    if (auth) return noSend(auth);
    fs.writeFileSync('ready', '', { flag: 'wx', mode: 0o600 });
    while (!fs.existsSync('permit') && Date.now() < req.deadline_ms)
      await new Promise(resolve => setTimeout(resolve, 20));
    if (Date.now() >= req.deadline_ms) return noSend('deadline_passed_before_send');
    sent = true;
    input.push(JSON.stringify({ purpose: 'identify_booted_build', tried: 'read_displayed_build_id',
      expected_build_sha256: req.expected, observed_build_sha256: req.observed }));
    await reading;
    if (!answer || denied) throw new Error('consult_incomplete');
  } finally {
    input.end();
    query.close();
    if (!await gone(child)) throw new Error('child_end_unknown');
  }
  if (sent) fs.writeSync(1, withoutKey(JSON.stringify({ advice: answer })) + '\n');
}

// Runs only as the program itself; a test that imports this file gets the parts below.
const entry = (() => { try { return fs.realpathSync(process.argv[1] || '') === fs.realpathSync(new URL(import.meta.url).pathname); } catch (_) { return false; } })();
if (entry) {
  const [mode, argument, keyFile] = process.argv.slice(2);
  if (mode === 'consult' && argument) consult(argument).catch(() => { process.exitCode = 1; });
  else if (mode === 'run' && argument) run(argument).catch(error => { emit('finished', { outcome: 'failed', reason: 'sidecar_internal_error', detail: bounded(error && error.message, 200) }, true); process.exit(1); });
  else if (mode === 'models' && argument && keyFile) models(argument, keyFile).catch(error => { fs.writeSync(1, withoutKey(JSON.stringify({ schema: MODELS_SCHEMA, available: false, reason: 'sidecar_internal_error', detail: bounded(error && error.message, 200) })) + '\n'); process.exit(1); });
  else { process.stderr.write('usage: sidecar.mjs run <request.json> | models <claude executable> <API key file>\n'); process.exit(64); }
}

export { consultationOptions, Copy, Refused, taskTools, LIMITS, readApiKey, authRefusal, accountRefusal, forbiddenEnvNames, modelName };
