"""Stands in for an AI that was told "メモリの負荷を見たい": it knows nothing of
panels but what `kagiroi-panel guide` says, starts with a mistake, and goes by
the answers it gets. It says what it does, for whoever watches.
"""
import difflib
import json
import re
import subprocess
import sys
import time


def panel(*words):
    while True:
        done = subprocess.run(["kagiroi-panel", *words], capture_output=True, text=True)
        if done.returncode != 75 or done.stdout:
            return done.returncode, (done.stdout or done.stderr).strip()
        time.sleep(1)


def say(text):
    print(text, flush=True)


say("AI の代役プログラムです。外部サービスへの接続はありません")
say("今回の依頼「メモリの負荷を見たい」")
code, guide = panel("guide")
if code:
    sys.exit("案内を読めません: " + guide)
part = lambda title: re.search(r"^%s.*\n((?:  .*\n?)+)" % title, guide, re.M)[1]
# A name, what it is, whether it can be shown per second.
values = {name: "/s 可" in about for name, about in re.findall(r"^  (\w+) +(.*):", part("値"), re.M)}
advice = dict(re.findall(r"「(.*?)」 → (.*)", part("断られたとき")))
say("案内を読みました。出せる値は %d 個です" % len(values))

label, value = "累計", "page_fault"  # not quite its name
while True:
    definition = "メモリの負荷 | %s: %s" % (label, value)
    say("\n試す: " + definition)
    code, text = panel("try", "mem", definition)
    if code == 1:
        say("断られた理由: " + text)
        todo = next((todo for why, todo in advice.items() if why in text), None)
        near = difflib.get_close_matches(value, values, 1)
        if not todo or "「値」" not in todo or not near:
            sys.exit("直し方が分かりません")
        say("案内の直し方: %s\n直す: %s → %s" % (todo, value, near[0]))
        value = near[0]
        continue
    if code:
        sys.exit("出せません: " + text)
    shown = json.loads(text[text.index("{"):])
    say("画面の表示: " + "、".join("%(label)s %(now)s" % one for one in shown["shows"]))
    say("答えを待っています")
    code = 75
    while code == 75:
        code, text = panel("result", "--wait", "100")
    shown = json.loads(text)
    if shown["state"] != "fix":
        break
    say("本人の一言: 「%s」" % shown["word"])
    if "秒" not in shown["word"] or not values[value]:
        sys.exit("一言のとおりに直せません")
    label, value = "増え方", value + "/s"
say({"kept": "残してもらえました", "dropped": "捨てられました"}.get(shown["state"], shown["state"]))
