"""Fetch random Wikipedia article intros (plain text) for building
character-frequency tables and test corpora. Polite: one request every 2s,
20 articles per request.

usage: python3 -I fetch.py OUTDIR SPEC MINCHARS
  SPEC = wiki[:variant], e.g. zh:zh-cn, zh:zh-tw, ja, ko
  Stops once OUTDIR/<variant or wiki>/ holds MINCHARS characters."""
import json, os, sys, time, urllib.error, urllib.parse, urllib.request

out, spec, want = sys.argv[1], sys.argv[2], int(sys.argv[3])
wiki, _, variant = spec.partition(":")
d = os.path.join(out, variant or wiki)
os.makedirs(d, exist_ok=True)
UA = {"User-Agent": "mojipad-corpus-builder/0.1 (text encoding research; https://github.com/bjmayor)"}

def have():
    n = 0
    for f in os.listdir(d):
        with open(os.path.join(d, f), encoding="utf-8") as fh:
            n += len(fh.read())
    return n

delay = 2.0
while have() < want:
    params = dict(action="query", generator="random", grnnamespace=0, grnlimit=20,
                  prop="extracts", exintro=1, explaintext=1, exlimit=20, format="json")
    if variant:
        params["variant"] = variant
    url = f"https://{wiki}.wikipedia.org/w/api.php?" + urllib.parse.urlencode(params)
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=30) as r:
            pages = json.load(r)["query"]["pages"]
    except urllib.error.HTTPError as e:
        delay = min(delay * 2, 60)
        print("http", e.code, "backing off", delay, file=sys.stderr)
        time.sleep(delay)
        continue
    delay = 2.0
    for p in pages.values():
        t = p.get("extract", "")
        if len(t) >= 80:
            with open(os.path.join(d, f"{p['pageid']}.txt"), "w") as f:
                f.write(t)
    time.sleep(delay)
print(d, len(os.listdir(d)), "files")
