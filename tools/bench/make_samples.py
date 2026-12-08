"""Build the encoding-detection benchmark: snippets of real text in legacy
encodings, at several lengths.

usage: python3 -I make_samples.py TESTDIR TRAINDIR OUTDIR
  TESTDIR/<lang>/*.txt   text fetched with tools/corpus/fetch.py
  TRAINDIR/<lang>/*.txt  articles used to build the frequency tables;
                         any article in both is skipped (no test on training data)
Writes OUTDIR/samples/<id>.bin (encoded bytes), <id>.txt (UTF-8 truth) and
OUTDIR/manifest.json."""
import json, os, random, sys

test, train, out = sys.argv[1:4]
# lang dir -> encodings (Python codec, WHATWG name)
ENCODINGS = {
    "zh-cn": [("gbk", "GBK")],
    "zh-tw": [("big5", "Big5")],
    "ja": [("shift_jis", "Shift_JIS"), ("euc_jp", "EUC-JP")],
    "ko": [("euc_kr", "EUC-KR")],
    "ru": [("cp1251", "windows-1251"), ("koi8_r", "KOI8-R")],
    "el": [("cp1253", "windows-1253")],
    "de": [("cp1252", "windows-1252")],
    "fr": [("cp1252", "windows-1252")],
    "es": [("cp1252", "windows-1252")],
    "pl": [("cp1250", "windows-1250")],
    "cs": [("cp1250", "windows-1250")],
    "tr": [("cp1254", "windows-1254")],
    "he": [("cp1255", "windows-1255")],
    "ar": [("cp1256", "windows-1256")],
    "th": [("cp874", "windows-874")],
}
LENGTHS = [10, 30, 100, 300, 1000]   # characters
PER_CELL = 60
rnd = random.Random(42)
os.makedirs(os.path.join(out, "samples"), exist_ok=True)
manifest = []

for lang, encs in ENCODINGS.items():
    d = os.path.join(test, lang)
    if not os.path.isdir(d):
        print("missing", lang, file=sys.stderr)
        continue
    seen = set(os.listdir(os.path.join(train, lang))) if os.path.isdir(os.path.join(train, lang)) else set()
    paras = []
    for name in sorted(os.listdir(d)):
        if name in seen:
            continue
        with open(os.path.join(d, name), encoding="utf-8") as f:
            paras += [p.strip() for p in f.read().split("\n") if p.strip()]
    text = "\n".join(paras)
    for codec, whatwg in encs:
        for length in LENGTHS:
            made = tries = 0
            while made < PER_CELL and tries < PER_CELL * 50:
                tries += 1
                start = rnd.randrange(0, max(1, len(text) - length))
                snippet = text[start:start + length]
                # Skip snippets without any non-ASCII text, and ones the
                # legacy encoding can't represent.
                if snippet.isascii():
                    continue
                try:
                    data = snippet.encode(codec)
                except UnicodeEncodeError:
                    continue
                sid = f"{len(manifest):05d}"
                with open(os.path.join(out, "samples", sid + ".bin"), "wb") as f:
                    f.write(data)
                with open(os.path.join(out, "samples", sid + ".txt"), "w", encoding="utf-8") as f:
                    f.write(snippet)
                manifest.append(dict(id=sid, lang=lang, encoding=whatwg, length=length))
                made += 1
            print(lang, whatwg, length, made, file=sys.stderr)

with open(os.path.join(out, "manifest.json"), "w") as f:
    json.dump(manifest, f, indent=0)
print(len(manifest), "samples", file=sys.stderr)
