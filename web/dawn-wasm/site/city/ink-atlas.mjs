// Soranowa 「記憶を編む街」, native/core/Kagiroi.cpp & Weave.cpp.
// Keep the original FlowEvent indices, coordinates (Y up, −Z forward) and radii.
// An island is an observation point, not necessarily a running service.
const sites = [
  ['Kernel', '保護・隔離・資源の多重化', 5, 9, -31],
  ['OrchestratorOS', '起動とプロセスの管理', -26, 11, -28],
  ['DisplayOS', 'Dawn・画面合成・入力', -21, 5, 18],
  ['StorageOS', '保存と読み出し', 24, 4, -2],
  ['NetworkOS', '通信とキュー', 39, 7, -30],
  ['DiagnosticsOS', '計測・プロセス統計', -56, 8, -9],
  ['MemoryOS', 'メモリ管理', 53, 17, -69],
  ['IOOS', '実行イメージ・入出力', -55, 20, -66],
  ['LinuxLibOS', '同一アドレス空間の Linux 実行層', -36, 12, -96],
  ['LinuxCompat', 'Linux 互換処理', 1, 1, -7],
  ['WindowsCompat', 'Windows 互換処理', 75, 19, -120],
  ['AgentWorkspaceOS', 'エージェント作業領域', -44, -1, 38],
  ['BrowserOS', 'ブラウザ操作', 4, 17, -94],
  ['MCPOS', 'ツールの呼び出し', -85, 18, -54],
  ['SimulationOS', 'シミュレーション環境', 101, 27, -71],
  ['Foreign Runner', 'x86-64 アプリの命令変換', -89, 29, -106],
  ['FutureOS', '記録をまとめる参照層', -18, 32, -140],
  ['VFS', 'ファイルシステムの共通層', 51, 4, 8],
  ['libOS Common', 'LibOS 共通機能', -85, 0, 4],
  ['Kagiroi RT', 'ネイティブ実行時ライブラリ', 79, -3, -17],
  ['Compat RT', '互換実行時ライブラリ', -48, -8, -64],
  ['kWasm RT', 'Wasm 実行環境', 6, -5, -84],
  ['Linux Guest App', 'Linux 互換ゲストアプリ', 98, 6, -55],
  ['Display KEX', '表示用の拡張', -9, 5, -53],
  ['TraceOS', '記録の発生元', -55, 23, -129],
  ['App', 'ゲストアプリケーション', -33, -4, 1],
  ['Host Collector', 'ホスト側の収集', 59, 29, -156],
  ['Other', '未分類の発生元', 106, 4, 11]
];

export const districts = Object.freeze(sites.map(([name, role, x, y, z], id) => Object.freeze({
  id, name, role, x, y, z,
  radius: id === 0 ? 8.36 : id === 2 ? 6.27 : id <= 5 ? 5.42 : 3.42 + 0.478 * (id % 4)
})));
