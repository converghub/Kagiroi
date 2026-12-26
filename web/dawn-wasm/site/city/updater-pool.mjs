// Count content digests, excluding startup, training and reserved evaluations.
export function availableModules(manifest, used) {
  const seen = new Set([...used, manifest.programs.wayland_probe_xdg_toplevel?.integrity,
    ...['kernel', 'display', 'storage', 'network', 'orchestrator', 'diagnostics', 'policy', 'recovery']
      .map(name => manifest[name]?.integrity)]);
  const items = [];
  for (const [name, record] of Object.entries(manifest.programs)) {
    if (!/^[a-zA-Z0-9_]+$/.test(name) || seen.has(record.integrity) || !record.gzip || record.size > 262144) continue;
    seen.add(record.integrity);
    items.push(['system/' + name, record]);
  }
  return items;
}

export function unseen(manifest, used) {
  const items = availableModules(manifest, used);
  if (items.length < 4) throw Error('未使用の実行ファイルが4種類必要です。新しい配布で再試験してください。');
  return items;
}
