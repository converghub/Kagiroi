#!/usr/bin/env python3
"""このMacで動くMuse（Hermes）を、Kagiroiの入口につなぐ準備。

It makes a Hermes profile of its own for each AI and writes this Mac's
residents' entrance into it. Without `--apply` it only prints what it would
do: it starts no program and writes nothing. It never logs in: the owner runs
the printed `hermes -p <profile> mcp login kagiroi`, enters the invitation code
in the browser and approves with the passkey in the workbench.

What it holds to:
- The entrance is http://127.0.0.1:<port>/mcp and the model is served on this
  Mac; any other address is refused.
- It makes and changes only profiles named kagiroi-... that it made itself
  (their description says so). An everyday profile is never changed; with
  `--model-from` two settings of one, the model's name and address, are read
  through Hermes.
- It opens no token file, and what Hermes prints is never shown.
- The profile offers the entrance's tools and no others: a toolset that Hermes
  turned on by itself is turned off, and Hermes is asked again.
- A second run changes nothing that is already so.

Several AIs join at once with one `--profile` each: a profile is one
connection, and two programs sharing one key would be cut off as a replay.

Python 3.9 standard library only:

  /usr/bin/python3 -I -S local_ai_setup.py hermes --url http://127.0.0.1:12082/mcp \\
      --profile kagiroi-muse --profile kagiroi-muse-2 [--apply]
"""

from __future__ import annotations

import argparse
import http.client
import ipaddress
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import urllib.parse

SERVER = "kagiroi"
# How this tool knows a profile it made; Hermes keeps it in profile.yaml.
MARK = "kagiroi local_ai_setup v1"
MARKED = re.compile(r"^description:\s*(['\"]?)" + re.escape(MARK) + r"\1\s*$", re.MULTILINE)
ENTRANCE = re.compile(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/mcp")
PROFILE = re.compile(r"kagiroi-[a-z0-9][a-z0-9_-]{0,40}")
MODEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:/@+-]{0,199}")
# The owner reads the page, makes a code and signs while Hermes waits.
LOGIN_WAIT_S = 1800
COMMAND_WAIT_S = 180
# One row of `hermes tools list`: "  ✓ enabled  web  🔍 Web Search".
LISTED = re.compile(r"^\s*[✓✗] (enabled|disabled)\s+([A-Za-z0-9][A-Za-z0-9_.-]{0,63})(?:\s|$)", re.MULTILINE)
COLOR = re.compile(r"\x1b\[[0-9;]*m")
# Hermes starts no conversation with a model that reads less than this at once.
WINDOW = 64_000
# Nothing else of this shell reaches Hermes: no key in it, and no HERMES_*
# that would point it at another profile or at a running gateway.
PASSED_ON = ("PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "LANG", "LC_ALL", "LC_CTYPE", "TERM")


class Refused(Exception):
    """One sentence for the person at the terminal; nothing more is done."""


def entrance_url(text):
    match = ENTRANCE.fullmatch(text or "")
    if not match or int(match.group(1)) > 65535:
        raise Refused("入口は、このMacの http://127.0.0.1:<番号>/mcp だけを使えます。作業画面のURLをそのまま貼ってください")
    return text


def model_url(text):
    """A model server on this Mac; an address elsewhere would send the work out."""
    refused = Refused("モデルの場所が、このMacの中（http://127.0.0.1:<番号>/…）ではありません。"
                      "このMacで動かしているモデルを --model と --model-url で指定してください")
    try:
        parsed = urllib.parse.urlsplit(text or "")
        host, port = parsed.hostname or "", parsed.port
        near = host == "localhost" or ipaddress.ip_address(host).is_loopback
    except ValueError:
        raise refused from None
    if (parsed.scheme != "http" or not near or not port or parsed.username is not None
            or parsed.password is not None or parsed.query or parsed.fragment
            or not re.fullmatch(r"[\x21-\x7e]{1,200}", text)):
        raise refused
    return text


def window_of(address, model):
    """How much the running model reads at once, as llama.cpp tells it; None
    when it is not running or does not say."""
    place = urllib.parse.urlsplit(address)
    link = http.client.HTTPConnection(place.hostname, place.port, timeout=3)
    try:
        link.request("GET", place.path.rstrip("/") + "/models")
        rows = json.loads(link.getresponse().read(1 << 20))["data"]
        row = next((row for row in rows if row["id"] == model), rows[0] if len(rows) == 1 else None)
        size = row["meta"]["n_ctx"]
    except (OSError, http.client.HTTPException, ValueError, KeyError, IndexError, TypeError):
        return None
    finally:
        link.close()
    return size if isinstance(size, int) and size > 0 else None


class Hermes:
    def __init__(self, program, home, run=subprocess.run):
        self.program, self.home, self.run = program, home, run
        self.environment = {name: os.environ[name] for name in PASSED_ON if name in os.environ}
        if home:
            self.environment["HERMES_HOME"] = home
        self.root = home or os.path.expanduser("~/.hermes")

    def shown(self, arguments):
        """The line a person would type for it."""
        prefix = "HERMES_HOME=" + shlex.quote(self.home) + " " if self.home else ""
        return prefix + "hermes " + " ".join(shlex.quote(part) for part in arguments)

    def ask(self, arguments):
        """Its answer, or None; what it said on a failure is not repeated."""
        try:
            done = self.run([self.program] + arguments, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            env=self.environment, timeout=COMMAND_WAIT_S)
        except (OSError, subprocess.SubprocessError):
            return None
        return done.stdout.decode("utf-8", "replace").strip() if done.returncode == 0 else None

    def setting(self, profile, key):
        """One setting as Hermes reads it, or None."""
        answer = self.ask(["-p", profile, "config", "get", "--json", key])
        try:
            return json.loads((answer or "").splitlines()[-1])
        except (IndexError, ValueError):
            return None

    def made_here(self, profile):
        """None: no such profile. True: this tool made it. False: someone else's."""
        directory = os.path.join(self.root, "profiles", profile)
        if not os.path.lexists(directory):
            return None
        if os.path.islink(directory):
            return False
        try:
            with open(os.path.join(directory, "profile.yaml"), "r", encoding="utf-8") as handle:
                return MARKED.search(handle.read(65536)) is not None
        except (OSError, ValueError):
            return False


def settings(profile, url, model, address):
    """The profile's settings, in the order Hermes takes them: naming the
    provider clears the address of the one before."""
    server = "mcp_servers." + SERVER
    return (
        ("model.provider", "custom"),
        ("model.base_url", address),
        ("model.default", model),
        (server + ".url", url),
        (server + ".auth", "oauth"),
        (server + ".oauth.client_name", "Hermes (" + profile + ")"),
        (server + ".oauth.timeout", LOGIN_WAIT_S),
        # Only the entrance's own tools, in the terminal chat.
        ("platform_toolsets.cli", [SERVER]),
    )


def make(profile):
    return ["profile", "create", profile, "--no-alias", "--no-skills", "--no-credentials",
            "--description", MARK]


def put(profile, key, value):
    return ["-p", profile, "config", "set", key, value if isinstance(value, str) else json.dumps(value)]


def plan(hermes, options, say):
    """Every profile is looked at before the first one is made."""
    found = {}
    for profile in options.profile:
        found[profile] = hermes.made_here(profile)
        if found[profile] is False:
            raise Refused(f"{profile} という名前のプロファイルが、すでにあります。この道具が作ったものではないので、変えません。"
                          "別の名前を --profile で指定してください")
    model, address = options.model or "<モデルの名前>", options.model_url or "<モデルの場所>"
    say("Kagiroiの入口: " + options.url)
    if options.model:
        say(f"モデル: {model}（{address}）")
    else:
        say(f"モデル: {options.model_from} プロファイルの名前と場所を読みます（ほかの設定と鍵は読みません）")
    say("入口のほかの道具が有効なら、無効にします。")
    for profile in options.profile:
        say("")
        say(f"[{profile}] " + ("前にこの道具が作ったものです。設定だけをそろえます" if found[profile] else "新しく作ります"))
        if not found[profile]:
            say("  " + hermes.shown(make(profile)))
        for key, value in settings(profile, options.url, model, address):
            say("  " + hermes.shown(put(profile, key, value)))
    return found


def model_of(hermes, options):
    if options.model:
        return options.model, options.model_url
    read = [hermes.setting(options.model_from, key) for key in ("model.default", "model.base_url")]
    if not all(isinstance(value, str) for value in read) or not MODEL.fullmatch(read[0]):
        raise Refused(f"{options.model_from} プロファイルから、モデルの名前と場所を読めませんでした。"
                      "--model と --model-url で指定してください")
    return read[0], model_url(read[1])


def step(hermes, arguments):
    if hermes.ask(arguments) is None:
        raise Refused("Hermesが、次の行を受け付けませんでした。もう一度実行しても、できたところまでは変わりません\n  "
                      + hermes.shown(arguments))


def others(hermes, profile):
    """The toolsets besides the entrance that the profile's chat would offer.
    `platform_toolsets.cli` does not settle it: Hermes installs plugins of its
    own and turns the toolset of a new one on by itself."""
    rows = LISTED.findall(COLOR.sub("", hermes.ask(["-p", profile, "tools", "list"]) or ""))
    if not rows:
        raise Refused(f"{profile} で使える道具を確かめられません。まだつながないでください")
    return [name for state, name in rows if state == "enabled" and name != SERVER]


def apply(hermes, options, found, say):
    model, address = model_of(hermes, options)
    for profile in options.profile:
        if found[profile] is None:
            step(hermes, make(profile))
            if hermes.made_here(profile) is not True:
                raise Refused(f"{profile} を作れたことを確かめられません。設定は書いていません")
        wanted = settings(profile, options.url, model, address)
        for key, value in wanted:
            if hermes.setting(profile, key) != value:
                step(hermes, put(profile, key, value))
        for name in others(hermes, profile):
            step(hermes, ["-p", profile, "tools", "disable", name])
        left = others(hermes, profile)
        if left:
            raise Refused(f"{profile} で、入口のほかの道具（{'、'.join(left)}）を無効にできません。まだつながないでください")
        for key, value in wanted:
            if hermes.setting(profile, key) != value:
                raise Refused(f"{profile} の {key} が、書いた値になっていません。まだつながないでください")
        say(f"[{profile}] できました")
    size = window_of(address, model)
    if size is not None and size < WINDOW:
        say("")
        say(f"いま動いているモデルが一度に読める長さは {size:,} トークンです。Hermes は {WINDOW:,} 以上でないと会話を始めません。")
        say("長くして起動し直してください（llama.cpp なら --ctx-size 65536）。Hermes は前の長さを5分ほど覚えているので、少し待ってから始めます。")


def next_steps(hermes, options, say):
    say("")
    say("このあと（1つずつ、終わってから次へ）")
    for profile in options.profile:
        say("  " + hermes.shown(["-p", profile, "mcp", "login", SERVER]))
    say("  ブラウザの許可の画面に、作業画面で作った招待コードを入れます。画面に出る6文字を作業画面に入れ、パスキーで許可します。")
    say("  使う道具は " + hermes.shown(["-p", options.profile[0], "tools", "list"]) + " で確かめられます。")
    say("やめるとき")
    say("  作業画面で鍵を無効にしてから、次を実行します。")
    for profile in options.profile:
        say("  " + hermes.shown(["-p", profile, "mcp", "logout", SERVER]))
        say("  " + hermes.shown(["profile", "delete", profile]))


def arguments(argv):
    parser = argparse.ArgumentParser(
        prog="local_ai_setup.py", description="このMacで動くMuse（Hermes）を、Kagiroiの入口につなぐ準備をします")
    parser.add_argument("ai", choices=("hermes",), help="つなぐAIを動かしているもの")
    parser.add_argument("--url", required=True, help="作業画面に出る、このMacの入口のURL")
    parser.add_argument("--profile", action="append", required=True,
                        help="作るプロファイルの名前（kagiroi- で始める）。AIごとに1つ、何度でも書けます")
    parser.add_argument("--model-from", default="default", help="モデルの名前と場所を読むプロファイル（既定は default）")
    parser.add_argument("--model", help="このMacで動くモデルの名前")
    parser.add_argument("--model-url", help="そのモデルの場所（http://127.0.0.1:<番号>/v1 など）")
    parser.add_argument("--hermes", help="hermes コマンドの場所")
    parser.add_argument("--hermes-home", help="いつもと別の場所で試すときの、Hermesのディレクトリ")
    parser.add_argument("--apply", action="store_true", help="表示した内容を実行します（付けなければ、何も変えません）")
    options = parser.parse_args(argv)
    if (options.model is None) != (options.model_url is None):
        parser.error("--model と --model-url は、両方を書いてください")
    return options


def check(options):
    entrance_url(options.url)
    for profile in options.profile:
        if not PROFILE.fullmatch(profile):
            raise Refused("プロファイルの名前は kagiroi- で始め、英小文字・数字・ハイフンで書いてください（例: kagiroi-muse）")
    if len(set(options.profile)) != len(options.profile):
        raise Refused("同じ名前が2つあります。プロファイルは、AIごとに分けてください")
    if options.model is not None:
        if not MODEL.fullmatch(options.model):
            raise Refused("モデルの名前に使えない文字があります")
        model_url(options.model_url)
    elif not re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,63}", options.model_from):
        raise Refused("--model-from のプロファイルの名前が正しくありません")
    if options.hermes_home:
        options.hermes_home = os.path.abspath(options.hermes_home)
    elif os.environ.get("HERMES_HOME"):
        raise Refused("HERMES_HOME が設定されています。使う場所を --hermes-home で書いてください")


def main(argv=None, out=None, run=subprocess.run):
    out = sys.stdout if out is None else out
    options = arguments(argv)

    def say(text):
        print(text, file=out, flush=True)

    try:
        check(options)
        program = options.hermes or shutil.which("hermes") or os.path.expanduser("~/.local/bin/hermes")
        if not os.access(program, os.X_OK):
            raise Refused("hermes が見つかりません。--hermes で場所を書いてください")
        hermes = Hermes(program, options.hermes_home, run)
        found = plan(hermes, options, say)
        say("")
        if not options.apply:
            say("まだ何も変えていません。この内容でよければ、同じ行に --apply を付けて実行してください。")
            return 0
        apply(hermes, options, found, say)
        next_steps(hermes, options, say)
    except Refused as refused:
        say(str(refused))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
