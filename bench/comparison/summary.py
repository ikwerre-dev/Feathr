"""Writes the numbers of the /comparison page from results/. python3 summary.py"""
import json, os
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = HERE + "/../../frontend/src/comparison.json"
def load(name):
    with open(f"{HERE}/results/{name}.json") as f: return json.load(f)
r3 = lambda x: float(f"{x:.3g}")
text, shot, long, batch, serve = load("text"), load("shot"), load("long"), load("batch"), load("serve-2")
batch |= load("batch-2")  # another program disturbed the first run of the script-built pages
def one(d, key, name):
    c = d[key]; assert c["hc"]["failed"] == c["bb"]["failed"] == 0
    return dict(name=name, time=[r3(c[t]["wall"]["median"]) for t in ("hc", "bb")], memory=[r3(c[t]["foot"]["median"]) for t in ("hc", "bb")])
def many(key, name):
    c = [batch[f"{key}:{t}"] for t in ("hc", "bb")]; assert all(x["clean"] and not x["wrong"] for x in c)
    return dict(name=name, time=[r3(x["wall"]["median"]) for x in c], memory=[r3(x["foot"]) for x in c])
def server(kind, name):
    c = [serve[t]["cells"][f"{kind}:c16"] for t in ("hc", "bb")]; assert all(x["clean"] and not x["failed"] for x in c)
    return dict(name=name, time=[r3(1e6 / x["rps"]) for x in c], memory=[r3(x["mem"]["foot"]) for x in c])
P, A, R, H = "Plain page", "Small app", "React app", "Heavy scripts"
groups = [
  dict(name="One page", what="Start, open one page, print its text, exit.", tests=[one(text, "text:page", P), one(text, "text:spa", A), one(text, "text:react", R), one(text, "text:heavy", H)]),
  dict(name="Many pages", what="One command that opens many different pages, ten at a time.", tests=[many("page:j10", "200 plain pages"), many("spa:j10", "200 small apps"), many("react:j10", "60 React apps"), many("heavy:j10", "30 heavy pages")]),
  dict(name="Busy server", what="Sixteen clients keep asking a running server for new pages. Time is for 1,000 pages.", tests=[server("page", "Plain pages"), server("spa", "Small apps"), server("react", "React apps"), server("heavy", "Heavy scripts")]),
  dict(name="Screenshots", what="Start, open one page, save a 1280×800 picture, exit.", tests=[one(shot, "shot:page", P), one(shot, "shot:styled", "Styled page"), one(shot, "shot:react", R), one(shot, "full:page", "Whole page, top to bottom"), one(long, "shot:large", "Table with 12,000 rows")]),
]
with open(OUT, "w") as f: json.dump(groups, f, indent=1, ensure_ascii=False); f.write("\n")
for g in groups:
    for t in g["tests"]: print(f"{g['name']:12} {t['name']:26} {t['time']} ms {t['memory']} MB")
