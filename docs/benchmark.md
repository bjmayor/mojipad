# Encoding detection benchmark

How often does a detector pick an encoding that gives back the original
text? Mojipad versus the detectors other tools use, on real text in 17
legacy encodings, from 10 to 1000 characters long. And how well does
Mojipad repair text that an earlier wrong conversion garbled?

**Summary (2026-12-08):**
- No locale hint: Mojipad ties Firefox's chardetng at **96.4%**. Both are
  ahead of chardet 7.7 and jschardet (VS Code) at 94.6%, uchardet (88.6%,
  used by Notepad++) and charset-normalizer (71.1%).
- On a Chinese, Japanese or Korean system: Mojipad stays at **96.1%**.
  chardetng with the same locale hint drops to 57–83%.

## Why the system-locale rows matter

A text editor knows the user's system language and wants to use it: on a
Chinese system an ambiguous file is more likely GBK than Big5. chardetng
accepts such a hint (meant for a web page's top-level domain), and Mojipad
passes the system locale to it.

Taken at face value the hint is harmful. Read on a zh-CN system:
- Big5, Shift_JIS and EUC-KR files are read as GBK.
- German "über" in Latin-1 becomes the rare hanzi "黚er".

Mojipad adds two checks on top of chardetng:
1. **Character frequency.** Each CJK reading is scored by how common its
   characters are in that language (tables built from Wikipedia text,
   [`tools/corpus`](../tools/corpus)). A clearly more natural reading wins.
2. **Fallback to the unbiased guess.** If the locale-biased CJK reading
   isn't natural but the unbiased guess is a single-byte encoding, that
   guess is used.

## Method

- **Text:** intros of random Wikipedia articles in 15 languages. None of
  these articles was used to build the frequency tables.
- **Samples:** snippets of 10, 30, 100, 300 and 1000 characters, cut at
  random positions, each containing at least one non-ASCII character. Each
  snippet is encoded in the language's legacy encoding(s). Snippets the
  encoding can't represent are skipped. 60 samples per cell, 5,100 in total.
- **Scoring:** a guess is correct when decoding the bytes with it gives
  back exactly the original text. GBK vs GB18030, or ISO-8859-1 vs
  windows-1252, therefore count as the same answer when the text is the
  same.
- **What's not tested:**
  - UTF-8 and UTF-16 (BOM, validity and zero-byte checks make them easy).
  - Mixed-language files.
  - Very large files.

Detectors: Mojipad (`mojipad-core`), chardetng 1.0 (Firefox), chardet
7.7.0, charset-normalizer 3.5.3 (used by `requests`), uchardet via
faust-cchardet 3.2.0 (Notepad++, many Linux tools), jschardet 4.1.0 (VS
Code).

## Accuracy by text length (%)

| Detector | 10 chars | 30 chars | 100 chars | 300 chars | 1000 chars | All |
|---|---|---|---|---|---|---|
| **Mojipad** | 91.4 | 95.7 | 98.3 | 98.9 | 97.5 | 96.4 |
| chardetng 1.0 (Firefox) | 91.4 | 95.6 | 98.3 | 98.9 | 97.5 | 96.4 |
| chardet 7.7.0 | 83.1 | 95.1 | 98.5 | 99.0 | 97.2 | 94.6 |
| charset-normalizer 3.5.3 | 21.4 | 69.5 | 86.0 | 91.7 | 87.2 | 71.1 |
| jschardet 4.1.0 | 83.0 | 95.1 | 98.5 | 99.0 | 97.2 | 94.6 |
| uchardet (cchardet 3.2.0) | 69.8 | 86.6 | 94.7 | 96.9 | 95.3 | 88.6 |
| **Mojipad**, zh-CN system | 90.4 | 95.6 | 98.1 | 98.9 | 97.5 | 96.1 |
| chardetng, zh-CN system | 36.6 | 47.5 | 57.8 | 68.0 | 73.3 | 56.7 |
| **Mojipad**, zh-TW system | 90.2 | 95.6 | 98.1 | 98.9 | 97.5 | 96.1 |
| chardetng, zh-TW system | 36.0 | 47.5 | 57.8 | 68.3 | 72.6 | 56.5 |
| **Mojipad**, ja-JP system | 90.3 | 95.6 | 98.1 | 98.9 | 97.5 | 96.1 |
| chardetng, ja-JP system | 34.3 | 45.7 | 58.8 | 73.8 | 85.8 | 59.7 |
| **Mojipad**, ko-KR system | 90.3 | 95.5 | 98.1 | 98.9 | 97.5 | 96.1 |
| chardetng, ko-KR system | 61.9 | 78.3 | 88.2 | 92.7 | 91.5 | 82.5 |

## Accuracy by language and encoding (%)

| Detector | zh-cn GBK | zh-tw Big5 | ja Shift_JIS | ja EUC-JP | ko EUC-KR | ru windows-1251 | ru KOI8-R | el windows-1253 | de windows-1252 | fr windows-1252 | es windows-1252 | pl windows-1250 | cs windows-1250 | tr windows-1254 | he windows-1255 | ar windows-1256 | th windows-874 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| **Mojipad** | 99.0 | 94.0 | 96.7 | 96.0 | 99.7 | 96.3 | 97.0 | 95.3 | 100.0 | 97.0 | 100.0 | 94.0 | 91.7 | 91.0 | 98.7 | 93.3 | 98.7 |
| chardetng 1.0 (Firefox) | 99.3 | 94.0 | 96.3 | 96.0 | 98.0 | 96.3 | 97.0 | 95.3 | 100.0 | 97.0 | 100.0 | 94.0 | 91.7 | 91.0 | 98.7 | 93.7 | 99.7 |
| chardet 7.7.0 | 99.0 | 93.7 | 94.7 | 89.3 | 98.7 | 95.7 | 93.3 | 97.7 | 94.3 | 88.7 | 94.3 | 94.7 | 90.7 | 93.3 | 96.7 | 96.3 | 97.0 |
| charset-normalizer 3.5.3 | 84.3 | 81.0 | 92.0 | 78.3 | 92.3 | 84.3 | 61.0 | 74.0 | 69.0 | 52.0 | 51.0 | 69.0 | 73.7 | 36.0 | 54.3 | 79.7 | 77.3 |
| jschardet 4.1.0 | 99.0 | 93.7 | 94.7 | 89.3 | 98.3 | 95.7 | 93.3 | 97.7 | 94.3 | 88.7 | 94.3 | 94.7 | 90.7 | 93.3 | 96.7 | 96.3 | 97.0 |
| uchardet (cchardet 3.2.0) | 86.0 | 86.7 | 90.7 | 72.7 | 85.7 | 97.3 | 93.3 | 94.7 | 90.7 | 78.0 | 91.7 | 90.7 | 90.0 | 84.0 | 95.7 | 92.7 | 86.7 |
| **Mojipad**, zh-CN system | 99.3 | 93.7 | 96.7 | 95.7 | 99.3 | 96.3 | 97.0 | 95.3 | 100.0 | 97.0 | 100.0 | 91.7 | 91.7 | 91.0 | 98.7 | 93.3 | 97.3 |
| chardetng, zh-CN system | 100.0 | 0.0 | 0.0 | 8.0 | 0.0 | 90.0 | 91.7 | 91.0 | 32.0 | 63.3 | 46.3 | 64.3 | 75.3 | 37.3 | 93.0 | 91.0 | 80.0 |
| **Mojipad**, zh-TW system | 99.0 | 94.0 | 97.0 | 95.3 | 99.3 | 96.3 | 97.0 | 95.3 | 100.0 | 97.0 | 100.0 | 91.7 | 91.7 | 91.0 | 98.7 | 93.3 | 96.7 |
| chardetng, zh-TW system | 4.7 | 94.0 | 0.0 | 6.0 | 0.0 | 90.0 | 91.7 | 91.0 | 32.0 | 63.3 | 46.3 | 64.3 | 75.3 | 37.3 | 93.0 | 91.0 | 80.0 |
| **Mojipad**, ja-JP system | 98.7 | 93.7 | 97.0 | 96.0 | 99.7 | 96.3 | 97.0 | 95.3 | 100.0 | 97.0 | 100.0 | 91.7 | 91.7 | 91.0 | 98.7 | 93.3 | 96.7 |
| chardetng, ja-JP system | 14.0 | 52.0 | 97.0 | 96.3 | 0.0 | 88.0 | 33.3 | 89.3 | 28.0 | 63.0 | 45.0 | 51.3 | 75.3 | 50.3 | 93.0 | 80.3 | 58.3 |
| **Mojipad**, ko-KR system | 99.0 | 93.7 | 96.7 | 95.7 | 99.7 | 96.3 | 97.0 | 95.3 | 100.0 | 97.0 | 100.0 | 91.7 | 91.7 | 91.0 | 98.7 | 93.3 | 96.7 |
| chardetng, ko-KR system | 1.7 | 90.3 | 60.0 | 67.7 | 99.7 | 90.3 | 91.7 | 91.0 | 94.7 | 93.0 | 99.7 | 78.7 | 89.3 | 90.3 | 93.0 | 91.0 | 81.0 |

## Mojibake repair

False alarms (a repair offered for correct text) on the 5100 clean samples: 0 (0.0%).

Samples of 30+ characters garbled on purpose. "Exact" and "wrong" count only samples whose
garbling lost no bytes (otherwise the lost characters come back as �):

| Garbled as | Samples | Repair offered (%) | Lossless samples | Recovered exactly (%) | Wrong repair (%) |
|---|---|---|---|---|---|
| GBK/Big5/Shift_JIS/EUC-JP/EUC-KR read as Windows-1252 | 1137 | 98.9 | 1137 | 98.6 | 0.3 |
| UTF-8 read as GBK | 4080 | 92.3 | 2269 | 88.7 | 0.0 |
| UTF-8 read as Windows-1252 | 4080 | 100.0 | 4080 | 100.0 | 0.0 |

## Reproduce

```sh
# 1. Text (polite: one request every 2 s; takes a while)
for s in zh:zh-cn zh:zh-tw ja ko ru el de fr es pl cs tr he ar th; do
  python3 -I tools/corpus/fetch.py /tmp/corpus/test $s 40000
done
# 2. Samples (TRAINDIR = the text the frequency tables were built from,
#    so overlapping articles are skipped)
python3 -I tools/bench/make_samples.py /tmp/corpus/test /tmp/corpus/raw /tmp/bench
# 3. Other detectors (in a virtualenv with chardet, charset-normalizer, faust-cchardet;
#    and a directory where `npm i jschardet` was run)
python tools/bench/run_python.py /tmp/bench
NODE_PATH=/path/to/node_modules node tools/bench/run_jschardet.js /tmp/bench
# 4. Mojipad + chardetng, and the tables above
cargo run --release -p mojipad-core --example bench -- /tmp/bench
```

Random articles differ from run to run, so the numbers move by a few
tenths of a percent.
