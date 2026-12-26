// The package directory is the SHA-256 of the exact inventory bytes. Use
// that digest to check configuration before it selects code or grants origins.
const root = new URL('./', import.meta.url);
export const bundleGeneration = root.pathname.split('/').at(-2);
let inventory;

function integrity(hex) {
  if (typeof hex !== 'string' || !/^[0-9a-f]{64}$/.test(hex))
    throw Error('配布ファイルのダイジェストが不正です。');
  return 'sha256-' + btoa(String.fromCharCode(...hex.match(/../g).map(byte => parseInt(byte, 16))));
}

async function read(name, hex) {
  const response = await fetch(new URL(name, root), {
    cache: 'force-cache', integrity: integrity(hex), redirect: 'error'
  });
  if (!response.ok) throw Error(name + ' を取得できません。');
  return response.json();
}

export async function bundleConfig(name) {
  if (name !== 'modules.json' && name !== 'linux.json') throw Error('未知の起動構成です。');
  inventory ??= read('assets.json', bundleGeneration);
  const files = await inventory;
  return read(name, files[name]);
}

// Offer the offline helper only as a download from this exact distribution.
export async function adviceSource() {
  const name = 'city/advice.json';
  inventory ??= read('assets.json', bundleGeneration);
  const { sha256:hex } = await read(name,(await inventory)[name]);
  // The optional CLI has its own distribution, outside the browser OS.
  const response = await fetch('/kagiroi-space/kagiroi-advice.py', {
    cache:'no-cache', credentials:'omit', mode:'same-origin', redirect:'error', integrity:integrity(hex)
  });
  if (!response.ok) throw Error('この配布世代の相談用ファイルが見つかりません。');
  return { hex, source:await response.text() };
}
