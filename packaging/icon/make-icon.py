#!/usr/bin/env python3
"""Mojipad icon: macOS rounded square, teal gradient, a sheet of paper with
the character 字 ("moji") and a few lines of text.
Writes icon.svg, renders assets/icon.png (1024 px) with Quick Look.
usage: python3 packaging/icon/make-icon.py   (macOS)

zi-path.txt is the outline of 字 from Noto Sans SC Bold (SIL Open Font
License 1.1, https://github.com/notofonts/noto-cjk), in font units (1000/em,
y up), so rendering doesn't depend on installed fonts."""
import pathlib, shutil, subprocess, tempfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent.parent

S = 0.34   # font units -> px
ZI = (HERE / "zi-path.txt").read_text().strip()
ZI_X = 512 - (63 + 938) / 2 * S   # glyph x bounds 63..938

SVG = f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
<defs>
 <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1">
  <stop offset="0" stop-color="#2dd4bf"/><stop offset=".55" stop-color="#0f9488"/><stop offset="1" stop-color="#0b5e58"/>
 </linearGradient>
 <linearGradient id="paper" x1="0" y1="0" x2="0" y2="1">
  <stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#eef3f2"/>
 </linearGradient>
 <linearGradient id="sheen" x1="0" y1="0" x2="0" y2="1">
  <stop offset="0" stop-color="#fff" stop-opacity=".30"/><stop offset=".45" stop-color="#fff" stop-opacity="0"/>
 </linearGradient>
 <filter id="shadow" x="-20%" y="-20%" width="140%" height="140%">
  <feDropShadow dx="0" dy="18" stdDeviation="22" flood-color="#032b28" flood-opacity=".45"/>
 </filter>
</defs>
<rect x="100" y="100" width="824" height="824" rx="185" fill="url(#bg)"/>
<rect x="100" y="100" width="824" height="824" rx="185" fill="url(#sheen)"/>
<g filter="url(#shadow)">
 <path d="M262 196 H662 L762 296 V828 Q762 848 742 848 H282 Q262 848 262 828 Z" fill="url(#paper)"/>
 <path d="M662 196 V276 Q662 296 682 296 H762 Z" fill="#c9dcd9"/>
</g>
<path transform="translate({ZI_X:.1f} 565) scale({S} -{S})" fill="#0f2d2a" d="{ZI}"/>
<rect x="322" y="640" width="380" height="30" rx="15" fill="#0f9488"/>
<rect x="322" y="700" width="300" height="30" rx="15" fill="#f59e0b"/>
<rect x="322" y="760" width="340" height="30" rx="15" fill="#94a3b8"/>
</svg>'''

def main():
    svg = HERE / "icon.svg"
    svg.write_text(SVG)
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(["qlmanage", "-t", "-s", "1024", "-o", tmp, str(svg)], check=True, capture_output=True)
        out = ROOT / "assets" / "icon.png"
        out.parent.mkdir(exist_ok=True)
        shutil.copy(pathlib.Path(tmp) / "icon.svg.png", out)
    print(out)

if __name__ == "__main__":
    main()
