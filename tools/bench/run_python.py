"""Run Python detectors over the benchmark samples.
usage: python run_python.py OUTDIR   (needs chardet, charset-normalizer, faust-cchardet)
Writes OUTDIR/pred-<detector>.json: {id: label or null}."""
import json, os, sys
import cchardet, chardet, charset_normalizer

out = sys.argv[1]
manifest = json.load(open(os.path.join(out, "manifest.json")))
def run(name, fn):
    preds = {}
    for m in manifest:
        data = open(os.path.join(out, "samples", m["id"] + ".bin"), "rb").read()
        try:
            preds[m["id"]] = fn(data)
        except Exception:
            preds[m["id"]] = None
    json.dump(preds, open(os.path.join(out, f"pred-{name}.json"), "w"))
    print(name, "done", file=sys.stderr)

def normalizer(b):
    best = charset_normalizer.from_bytes(b).best()
    return best.encoding if best else None

run(f"chardet {chardet.__version__}", lambda b: chardet.detect(b)["encoding"])
run(f"charset-normalizer {charset_normalizer.__version__}", normalizer)
run(f"uchardet (cchardet {cchardet.__version__})", lambda b: cchardet.detect(b)["encoding"])
