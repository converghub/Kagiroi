#!/usr/bin/env python3
"""Kagiroi の開発を始める。引数なしで初回テストを実行します。"""
import argparse
import codecs
import collections
import contextlib
import errno
import functools
import http.server
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parent
PYTHON = [sys.executable, "-I", "-S", "-B"]
BROKER = "out/broker/bin/kagiroi-broker"
CYCLE = "scripts/kagiroi_dev_cycle.py"
LOGS = "out/dev"
WASM = "wasm32-unknown-unknown"
CARGO_ENV = 'if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi'
DEMO_PORT = 8080
ACTIONS = {
    "test": "製品情報・同梱物・開発手順をオフラインで検査（Python 3.11+ と Git 2.28+）",
    "setup": "配布版の初回 Git 初期化と、この作業ツリー専用の broker の導入（--dev-cycle で check と run の設定も作る）",
    "example": "一時ディレクトリでファイルの登録・削除・復元を試す（VM 不要）",
    "pkg": "パッケージ形式、登録と復元、CLI のテスト",
    "demo": "小さな Wasm デモをビルドして 127.0.0.1:8080 で開く（Ctrl+C で終わる）",
    "web": "DisplayOS の Wasm をビルドして Dawn の Node.js テストを実行",
    "doctor": "macOS で開発サイクルを実行できるか診断",
    "check": "macOS で変更に対応する代表テストを実行",
    "run": "macOS で変更に対応する開発サイクルを実行",
    "desktop": "macOS の QEMU でデスクトップを起動（--prepare-only なら起動用書庫の準備のみ）",
}


def stop(japanese, english, *commands):
    """理由を日本語と英語で知らせて終わる。次に実行するコマンドがあれば、最後に並べる。"""
    raise SystemExit("\n".join([japanese, english, *("  " + command for command in commands)]))


def require_python():
    """古い Python には、使い方の一覧より先に、新しい版の入れ方を見せる。"""
    if sys.version_info >= (3, 11):
        return
    current = ".".join(map(str, sys.version_info[:3]))
    japanese = f"Python 3.11 以降が必要です。今の Python は {current} です。"
    english = f"Python 3.11 or later is required. This is Python {current}."
    newer = next((name for name in (f"python3.{minor}" for minor in range(30, 10, -1)) if shutil.which(name)), None)
    if newer:
        stop(japanese + "このコンピューターには新しい版もあるので、次のように実行してください。",
             english + " A newer one is installed here. Run this instead.",
             shlex.join([newer, "dev.py", *sys.argv[1:]]))
    if sys.platform == "darwin":
        stop(japanese + "Homebrew があれば次の行で入ります。なければ https://www.python.org/downloads/ から入れてください。"
             "入れた後は、新しいターミナルで実行します。",
             english + " Homebrew installs it with the line below. Without Homebrew, use the installer from "
             "https://www.python.org/downloads/. Then open a new terminal.", "brew install python")
    stop(japanese + "Ubuntu 22.04 では次の行で入ります。その後は python3 を python3.11 と読み替えてください。",
         english + " On Ubuntu 22.04 the line below installs it. Then type python3.11 instead of python3.",
         "sudo apt-get install python3.11")


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def helpers():
    """broker の導入と開発サイクルのモジュール。Python の版を確かめてから読み込む。"""
    sys.path.insert(0, str(Path(__file__).resolve().parent / "scripts"))
    sys.dont_write_bytecode = True
    import kagiroi_broker_install as installer
    import kagiroi_dev_cycle as cycle
    return installer, cycle


def refuse_environment():
    """broker が受け付けない環境変数を、ビルドの前に名前だけで知らせる。"""
    installer, cycle = helpers()
    secret = cycle.secret_env_names(ROOT)
    wrappers = [name for name in installer.COMPILER_WRAPPER_ENV if os.environ.get(name)]
    if not secret and not wrappers:
        return
    found = []
    if secret:
        found.append("トークンやパスワードらしい名前の環境変数（secret-looking variables）: " + ", ".join(secret))
    if wrappers:
        found.append("コンパイラを差し替える環境変数（compiler wrappers）: " + ", ".join(wrappers))
    # macOS の Python では、起動した名前が長い実体のパスに変わる。
    python = sys.orig_argv[0] if sys.orig_argv[0].startswith("python") else "python3"
    stop("\n".join(["次の環境変数があるため、始めませんでした。", *found,
                    "次のように外して実行してください。今の端末の設定は変わりません。"]),
         "It did not start because of these environment variables. Leave them out for this command.",
         installer.without_environment(secret + wrappers, [python, *sys.argv]))


def protect_checkout():
    """umask 002 で clone や pull、展開をしたソースから、自分以外の書き込みの許可を外す。

    broker は、ほかの人が書き換えられる設定では動かない。Git はこの許可を記録しないので、差分は出ない。"""
    if not helpers()[1].group_writable(ROOT):
        return
    names = run("git", "ls-files", "-z", text=True, stdout=subprocess.PIPE).stdout.split("\0")
    files = {ROOT / name for name in names if name}
    folders = {folder for file in files for folder in file.parents if folder.is_relative_to(ROOT)}
    for path in files | folders:
        if os.path.lexists(path) and not path.is_symlink() and path.stat().st_mode & 0o022:
            path.chmod(path.stat().st_mode & 0o7755)
    print("この作業場所のファイルから、自分以外のユーザーの書き込みの許可を外しました。", flush=True)


def within_checkout(text):
    """記録の場所を、この作業場所からの相対パスにする。Issue に貼っても、手元のフォルダの名前は出ない。"""
    return text.replace(f"evidence={ROOT}/", "evidence=")


def adopted_evidence(evidence):
    """再利用された実行があるときだけ、その記録を指すログの1行を返す。"""
    try:
        record = json.loads((ROOT / evidence.removeprefix("evidence=")).read_text())
        owner = record["adopted_owner_terminal"]
        path = owner["path"]
        if owner["required"] is True and isinstance(path, str) and path:
            return within_checkout(f"evidence={path}")
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return None


@contextlib.contextmanager
def progress():
    """子の標準エラーを画面に流しながら、終わりの部分を取っておく。端末なら、子にも端末に見せる。"""
    terminal = sys.stderr.isatty()
    source, sink = os.openpty() if terminal else os.pipe()
    if terminal:
        import termios
        mode = termios.tcgetattr(sink)
        mode[1] &= ~termios.OPOST
        termios.tcsetattr(sink, termios.TCSANOW, mode)
        termios.tcsetwinsize(sink, termios.tcgetwinsize(sys.stderr))
    kept = collections.deque(maxlen=64)

    def relay():
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        while True:
            try:
                data = os.read(source, 4096)
            except OSError:  # Linux の端末は、書き手がいなくなると EIO を返す。
                data = b""
            text = decoder.decode(data, final=not data)
            kept.append(text)
            # 出力先が先に閉じても読み続ける。読むのをやめると、子が書けずに止まる。
            with contextlib.suppress(OSError):
                sys.stderr.write(text)
                sys.stderr.flush()
            if not data:
                return

    relaying = threading.Thread(target=relay, daemon=True)
    relaying.start()
    try:
        yield sink, kept
    finally:
        if terminal:
            termios.tcdrain(sink)
        os.close(sink)
        relaying.join(5)
        if not relaying.is_alive():
            os.close(source)


def refusal(kept):
    """broker が最後に書いた、止めた理由と次にすることの2行。"""
    lines = re.findall(r"kagiroi-broker: [^\r\n]*", "".join(kept))[-2:]
    return lines if lines and lines[-1].startswith("kagiroi-broker: next: ") else []


def logged(name, command, *, append=False, quiet=False, **kwargs):
    """詳しい出力を out/dev に残し、失敗したときだけ画面にも出す。

    進み具合の表示（標準エラー）は画面に流す。quiet ならそれも記録に入れる。"""
    log = ROOT / LOGS / (name + ".log")
    log.parent.mkdir(parents=True, exist_ok=True)
    with contextlib.nullcontext((subprocess.STDOUT, [])) if quiet else progress() as (errors, kept):
        result = subprocess.run(command, cwd=ROOT, text=True, errors="replace", stdout=subprocess.PIPE,
                                stderr=errors, **kwargs)
    details = within_checkout(result.stdout)
    lines = details.splitlines()
    reasons = refusal(kept) if result.returncode else []
    # 新しいビルドでも記録の場所だけが返る。再利用した実行のログだけを残す。
    adopted = None
    if result.returncode == 0 and lines and all(line.startswith("evidence=") for line in lines):
        adopted = adopted_evidence(lines[-1])
    if not (adopted and log.is_file() and adopted in log.read_text(errors="replace").splitlines()):
        with log.open("a" if append else "w") as output:
            output.write(details + "".join(line + "\n" for line in reasons))
    if result.returncode:
        print(details, end="", flush=True)
        if re.search(r'"broker_entry_(?!install_)', details):
            print("broker が今のソースと合っていません。python3 dev.py setup で導入し直してください。\n"
                  "The broker does not match the sources. Run python3 dev.py setup again.", file=sys.stderr)
        elif command[0] == BROKER and result.returncode in (73, 75, 78):
            mac = sys.platform == "darwin"
            print("broker が止めました。理由と次にすることは「kagiroi-broker:」で始まる行にあります。"
                  + ("python3 dev.py doctor でも原因を調べられます。" if mac else "") + "\n"
                  "The broker stopped it. The lines that start with \"kagiroi-broker:\" say why and what to do next."
                  + (" python3 dev.py doctor can also find the cause." if mac else ""), file=sys.stderr)
        shown = log.relative_to(ROOT)
        print("\n".join([f"失敗しました。この出力は {shown} にもあります。",
                         f"It failed. This output is also in {shown}.", *reasons]), file=sys.stderr)
        raise subprocess.CalledProcessError(result.returncode, command)
    return adopted is not None, log.relative_to(ROOT)


def require_cargo():
    """準備のスクリプトは、ログインの設定を書き換えない。新しいターミナルには cargo への PATH がない。"""
    if not shutil.which("cargo"):
        stop("cargo が見つかりません。Rust をまだ入れていないときは、README.md の「必要なものを入れる」を読んでください。"
             "入れてあるときは、ターミナルを開くたびに、先に次の行を実行します。",
             "cargo was not found. If Rust is not installed yet, read \"Install the tools\" in README.en.md. "
             "If it is, run this line first in every new terminal.", CARGO_ENV)


def require_wasm():
    """rustup は、足りないターゲットを自分では入れない。"""
    installed = run("rustup", "target", "list", "--installed", text=True, stdout=subprocess.PIPE)
    if WASM not in installed.stdout.splitlines():
        stop("Rust に Wasm のターゲットがありません。次の行を1回実行してください。",
             "Rust has no Wasm target yet. Run this line once.", f"rustup target add {WASM}")


def broker(scope, *args):
    if not (ROOT / BROKER).is_file():
        stop("この場所には broker がまだありません。先に次の行を実行してください。",
             "The broker is not installed in this folder yet. Run this first.", "python3 dev.py setup")
    require_cargo()
    return (BROKER, "--scope", scope, "--execution-class", "authority-free-local-diagnostic",
            "--timeout-secs", "1200", "--", "cargo", *args)


def cargo_test(scope, passed, *args, shown=None):
    reused, log = logged(scope, broker(scope, "test", "--locked", *args))
    if shown:
        for line in re.findall(f"^test {shown} .*$", (ROOT / log).read_text(), re.M):
            print(line)
    source = "前回と同じ内容なので、前回の合格結果を使いました。" if reused else ""
    print(f"{passed}{source}詳しい出力は {log} にあります。")


def require_version(program, minimum):
    required = ".".join(map(str, minimum))
    if not shutil.which(program):
        stop(f"{program} が見つかりません。{required} 以降をインストールしてください。",
             f"{program} was not found. Install version {required} or later.")
    version = run(program, "--version", text=True, stdout=subprocess.PIPE).stdout.strip()
    match = re.match(r"(?:git version |v)([0-9]+)\.([0-9]+)\.", version)
    if not match or tuple(map(int, match.groups())) < minimum:
        stop(f"{program} {required} 以降が必要です。今の版は {version} です。",
             f"{program} {required} or later is required. This is {version}.")


def first_test():
    """ソースの検査。始める前のツリーを変えないよう、記録のファイルは作らない。"""
    for subject, script in (("製品情報とバージョン", "kagiroi_check_identity_test.py"),
                            ("ライセンス、同梱物、文書のリンク", "kagiroi_source_attribution_test.py")):
        result = subprocess.run((*PYTHON, f"scripts/tests/{script}"), cwd=ROOT, text=True, errors="replace",
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if result.returncode:
            print(result.stdout, end="", flush=True)
            print(f"{subject}の検査に失敗しました。上の FAIL か ERROR の行に、理由があります。\n"
                  "The first test failed. The FAIL or ERROR lines above say why.", file=sys.stderr)
            raise subprocess.CalledProcessError(result.returncode, script)
        ran, skipped = (re.search(pattern, result.stdout, re.M) for pattern in (r"^Ran (\d+) tests? in", r"^OK \(skipped=(\d+)\)"))
        print(f"{subject}: {ran[1]}件を実行"
              + (f"（うち{skipped[1]}件は開発用のリポジトリだけで使うため省略）" if skipped else ""), flush=True)
    print("初回テストに合格しました。次の手順は python3 dev.py --help で確認できます。")


def setup(dev_cycle=False):
    # Check the untouched distribution before creating any build output under it.
    if not os.path.lexists(ROOT / ".git"):
        if not (ROOT / "SOURCE_DISTRIBUTION.json").is_file():
            stop("このフォルダには Git の記録がありません。GitHub の「Download ZIP」で取得したソースでは、ビルドできません。"
                 "git clone で取得し直してください。",
                 "This folder has no Git history. A source from \"Download ZIP\" on GitHub cannot be built. "
                 "Get it with git clone instead.",
                 "git clone https://github.com/converghub/Kagiroi.git", "cd Kagiroi", "python3 dev.py setup")
        run(*PYTHON, "scripts/public_source/checkout.py", "--init-git")
    protect_checkout()
    if sys.platform == "darwin":
        tools = Path("/Library/Developer/CommandLineTools/usr/bin")
        if not all(os.access(tools / program, os.X_OK) for program in ("git", "python3")):
            stop("broker には Command Line Tools が必要です。Xcode だけでは足りません。次の順に実行してください。",
                 "The broker needs the Command Line Tools. Xcode alone is not enough. Run these in this order.",
                 "xcode-select --install", "python3 dev.py setup")
    elif sys.platform.startswith("linux") and not os.access("/usr/bin/ps", os.X_OK):
        stop("broker には /usr/bin/ps が必要です。procps か procps-ng のパッケージを入れてください。",
             "The broker needs /usr/bin/ps. Install the package procps or procps-ng.")
    # 足りないものがあると、直し方だけが標準エラーに出る。
    rust = subprocess.run(("bash", "scripts/cargo_check.sh", "--check-only"), cwd=ROOT, text=True, errors="replace",
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    log = ROOT / LOGS / "setup.log"
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text(rust.stdout + (rust.stderr or ""))
    if rust.returncode:
        shown = log.relative_to(ROOT)
        print(f"Rust を使う準備ができていません。調べた結果は {shown} にあります。\n"
              f"Rust is not ready. What was found is in {shown}.\n", file=sys.stderr)
        raise SystemExit((rust.stderr or rust.stdout).rstrip())
    print("Rust の設定を確認しました。broker をビルドしています。初回は、依存関係のダウンロードを含めて数分かかることがあります。", flush=True)
    started = time.monotonic()
    logged("setup", (*PYTHON, "scripts/kagiroi_broker_install.py"), append=True, quiet=True)
    _, log = logged("setup", (BROKER, "--check-instructions"), append=True, quiet=True)
    print(f"broker を導入しました（{time.monotonic() - started:.0f}秒）。詳しい出力は {log} にあります。", flush=True)
    if dev_cycle:
        run(*PYTHON, CYCLE, "host-setup")
        print("準備完了。check と run に足りないものは python3 dev.py doctor で確かめられます。")
    else:
        print("準備完了。python3 dev.py example で登録と復元を試せます。")


def demo():
    # ビルドの間だけ broker を使う。配信まで任せると、開いている間、この場所のほかのビルドが待たされる。
    build = broker("policy-demo", "run", "--locked", "--package", "xtask", "--", "wasm-web-demo", "--release")
    require_wasm()
    logs = ROOT / LOGS
    # 毎回別のフォルダに作る。broker が前の結果を使い回しても、開いている中身は変わらない。
    folder = logs / f"demo-{time.time_ns()}"
    pages = functools.partial(http.server.SimpleHTTPRequestHandler, directory=folder / "site")
    try:
        # 先にポートを取る。使われていれば、長いビルドの前に分かる。
        server = http.server.ThreadingHTTPServer(("127.0.0.1", DEMO_PORT), pages)
    except OSError as error:
        if error.errno != errno.EADDRINUSE:
            raise
        stop(f"127.0.0.1:{DEMO_PORT} は、ほかのプログラムが使っています。前に開いたデモなら、そのターミナルで Ctrl+C を押してください。"
             "次の行で、使っているプログラムを調べられます。",
             f"Another program uses 127.0.0.1:{DEMO_PORT}. If it is an earlier demo, press Ctrl+C in its terminal. "
             "This line shows which program it is.", f"lsof -nP -iTCP:{DEMO_PORT} -sTCP:LISTEN")
    try:
        # ポートを取れたので、残っているフォルダは、途中で切れた前のデモのもの。
        for left in logs.glob("demo-*"):
            shutil.rmtree(left)
        folder.mkdir(parents=True)
        logged("policy-demo", (*build, "--out-dir", str((folder / "site").relative_to(ROOT))))
        print(f"ブラウザで http://127.0.0.1:{DEMO_PORT}/ を開いてください。終わるときは Ctrl+C を押します。", flush=True)
        server.serve_forever()
    finally:
        server.server_close()
        shutil.rmtree(folder, ignore_errors=True)


def web():
    require_version("node", (22, 13))
    require_cargo()
    require_wasm()
    tests = sorted((ROOT / "web/dawn-wasm/tests").glob("*.test.mjs"))
    if not tests:
        stop("web/dawn-wasm/tests にテストがありません。", "There are no tests in web/dawn-wasm/tests.")
    logged("dawn-display-web", broker(
        "dawn-display-web", "build", "--locked", "--release", "--target", WASM, "--target-dir", "out/cargo",
        "--package", "displayos", "--bin", "displayos", "--features", "shell-wasm-panels"))
    wasm = ROOT / "out/cargo" / WASM / "release/displayos.wasm"
    if not wasm.is_file():
        stop("DisplayOS の出力がありません。ビルドの出力先を確認してください。",
             "The build left no DisplayOS module here. Check where it writes.", str(wasm))
    _, log = logged("dawn-node-tests", ("node", "--test", *tests), env=dict(os.environ, KAGIROI_DAWN_PQC_WASM=str(wasm)))
    print(f"DisplayOS の Wasm をビルドし、Dawn の Node.js テストに合格しました。詳しい出力は {log} にあります。")


def main():
    require_python()
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="\n".join(f"  {name:9} {description}" for name, description in ACTIONS.items()))
    parser.add_argument("action", choices=ACTIONS, nargs="?", default="test")
    parser.add_argument("options", nargs=argparse.REMAINDER, help="check・run・desktop の追加引数と、setup の --dev-cycle")
    args = parser.parse_args()
    asks_help = bool({"-h", "--help"}.intersection(args.options))
    dev_cycle = args.action == "setup" and args.options == ["--dev-cycle"]
    macos_only = args.action in ("desktop", "doctor", "check", "run") or dev_cycle
    if (macos_only or args.action == "demo") and not asks_help:
        if macos_only and sys.platform != "darwin":
            command = " ".join([args.action, *args.options[:dev_cycle]])
            parser.error(f"{command} は、今のところ macOS だけで使えます。"
                         "Linux・WSL では、python3 dev.py の初回テストと、準備の後に example・pkg・web・demo を使えます。\n"
                         f"{command} needs macOS for now. On Linux and WSL you can use the first test, and after setup "
                         "example, pkg, web and demo.")
        if re.search(r"\s", str(ROOT), re.ASCII):
            parser.error("このフォルダのパスに空白があるため、Cargo が使えません。親フォルダも含め、空白のない場所に置いてください。\n"
                         "The path of this folder has a space, which Cargo cannot use here. Move it to a path without one.")
    if args.options and not dev_cycle and args.action not in ("check", "run", "desktop", "doctor"):
        parser.error("setup に付けられるのは --dev-cycle だけです。\nThe only option of setup is --dev-cycle."
                     if args.action == "setup" else
                     f"{args.action} は追加の引数を取りません。\n{args.action} takes no options.")
    # umask が 002 の環境でも、broker と out をグループが書き込めるようには作らない。
    os.umask(os.umask(0o022) | 0o022)
    if args.action not in ("test", "doctor") and not asks_help:
        refuse_environment()
        if args.action != "setup":
            protect_checkout()
        # check と run は、計画を立てる道具をビルドした後で初めてこれらがないと分かる。
        if args.action in ("check", "run") and (reasons := helpers()[1].unprepared(ROOT)):
            raise SystemExit("\n".join(reasons))
    if args.action in ("check", "run", "desktop", "doctor"):
        run(*PYTHON, CYCLE, args.action, *args.options)
        return
    if args.action in ("test", "setup"):
        require_version("git", (2, 28))
    if args.action == "test":
        first_test()
    elif args.action == "setup":
        setup(dev_cycle)
    elif args.action == "example":
        cargo_test("pkg-example", "greeting.txt をパッケージから復元し、元のファイルとの一致を確認しました。",
                   "--package", "kagiroi_pkg_tool", "--test", "cli",
                   shown="example_packs_a_text_file_and_restores_it_after_removal")
    elif args.action == "pkg":
        cargo_test("pkg-host", "パッケージ形式と CLI のテストに合格しました。",
                   "--package", "kagiroi_pkg_format", "--package", "kagiroi_pkg_tool",
                   "--no-fail-fast", "--", "--include-ignored")
    elif args.action == "demo":
        demo()
    elif args.action == "web":
        web()


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode if error.returncode > 0 else 128 - error.returncode)
    except OSError as error:
        sys.exit(f"{error}\n必要なものがそろっているか、README.md で確かめてください。\n"
                 "Check in README.en.md that everything it asks for is installed.")
