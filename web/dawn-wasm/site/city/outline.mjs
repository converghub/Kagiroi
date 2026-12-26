// All note renderers receive the same pinned face, including the replicas.
// Digest verification takes place before any font bytes reach the Wasm VM.
export async function loadFace(outline) {
  if (!/^sha(256|384|512)-[A-Za-z0-9+/]+=*$/.test(outline?.integrity ?? ''))
    throw Error('日本語フォントの配布情報がありません。');
  const response = await fetch(new URL('../fonts/NotoSansJP-Regular.otf',import.meta.url),
    {integrity:outline.integrity, redirect:'error'});
  if (!response.ok) throw Error('日本語フォントを取得できません。');
  const bytes = await response.arrayBuffer();
  if (bytes.byteLength !== outline.size) throw Error('日本語フォントの長さが一致しません。');
  return bytes;
}
export function applyFace(api,bytes) {
  const ptr = api.ui_outline_buffer(bytes.byteLength);
  if (!ptr) throw Error('日本語フォント用のメモリを確保できません。');
  new Uint8Array(api.memory.buffer,ptr,bytes.byteLength).set(new Uint8Array(bytes));
  if (!api.ui_outline_install()) throw Error('日本語フォントを読み込めません。');
}
