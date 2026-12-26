// The shell parses the line and owns its editor. Only the page can reach
// the app launcher, the Linux terminal and the desktop's other windows.
const encoder = new TextEncoder();
export const NO_USERLAND = '軽量版に Linux 端末はありません。導入手順は web/dawn-wasm/README.md をご覧ください。';
export function bounded(text) {
  const bytes = new Uint8Array(7920);
  const {read} = encoder.encodeInto(text, bytes);
  return read === text.length ? text : text.slice(0, read) + '\n… 出力を省略しました。';
}

export async function execute({kind, argument}, apps, linux, signal) {
  switch (kind) {
    case 1: {
      let output = '';
      const code = await apps.start(argument, {
        signal,
        write: text => { if (output.length < 8192) output += text.slice(0, 8192); }
      });
      if (signal.aborted) return bounded(output) + '\n停止しました。';
      if (code === undefined) throw Error('アプリを起動できません。apps で名前と実行中のアプリを確認してください。');
      if (code===256) return bounded(output) + '\n正常な終了を確認できません。Kagiroi アプリで状態を確認してください。';
      return bounded(output) + (output && !output.endsWith('\n') ? '\n' : '') + '終了コード ' + code;
    }
    case 2:
      return apps.list().join('\n');
    case 3:
      return bounded(await linux(argument, signal));
    case 4:
      if (document.getElementById('linux-tab').hidden)
        throw Error(NO_USERLAND);
      location.hash = 'linux';
      return '';
    case 5:
      location.hash = 'notes';
      return '';
    default:
      throw Error('未知の実行要求です。');
  }
}
