// Run jschardet (the detector VS Code uses) over the benchmark samples.
// usage: NODE_PATH=<dir with jschardet> node run_jschardet.js OUTDIR
const fs = require("fs"), path = require("path");
const jschardet = require("jschardet");
const out = process.argv[2];
const manifest = JSON.parse(fs.readFileSync(path.join(out, "manifest.json")));
const preds = {};
for (const m of manifest) {
  const data = fs.readFileSync(path.join(out, "samples", m.id + ".bin"));
  try { preds[m.id] = jschardet.detect(data).encoding || null; } catch { preds[m.id] = null; }
}
const version = require("jschardet/package.json").version;
fs.writeFileSync(path.join(out, `pred-jschardet ${version}.json`), JSON.stringify(preds));
