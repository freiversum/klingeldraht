#!/usr/bin/env python3
"""Builds the fax test page. Pure black and white, as a fax knows no gray.

Needs chromium, qrencode and the fonts IBM Plex Sans and IBM Plex Mono.
"""
import re
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).parent
OUT = HERE / "testpage-a4-linux-fax.pdf"


def bars(upright, x, y, w, h, pairs):
    """Line pairs per mm. Sizes in mm."""
    step = 1 / pairs
    out, at = [], 0
    while at + step / 2 <= (w if upright else h) + 1e-6:
        out.append(f'<rect x="{x + at:.3f}" y="{y}" width="{step / 2:.3f}" height="{h}"/>' if upright else
                   f'<rect x="{x}" y="{y + at:.3f}" width="{w}" height="{step / 2:.3f}"/>')
        at += step
    return "".join(out)


def resolution():
    out = []
    for i, pairs in enumerate((1, 2, 3, 4)):
        y = i * 6.4
        out.append(bars(True, 0, y, 24, 5, pairs))
        out.append(bars(False, 28, y, 24, 5, pairs))
        out.append(f'<text x="55" y="{y + 3.4}">{pairs} lp/mm</text>')
    return f'<svg width="78mm" height="25mm" viewBox="0 0 78 25">{"".join(out)}</svg>'


def halftone():
    """Gray made of dots, the only way through a fax. Above half, of holes."""
    out, cell, step = [], 2, 170 / 9 + .25
    for i in range(9):
        share, x0 = (i + 1) / 10, i * step
        dark = share > .5
        side = cell * (1 - share if dark else share) ** .5
        if dark:
            out.append(f'<rect x="{x0:.2f}" y="0" width="16" height="10"/>')
        for a in range(8):
            for b in range(5):
                x, y = x0 + a * cell + (cell - side) / 2, b * cell + (cell - side) / 2
                out.append(f'<rect x="{x:.2f}" y="{y:.2f}" width="{side:.2f}" height="{side:.2f}" fill="{"#fff" if dark else "#000"}"/>')
        out.append(f'<text x="{x0:.2f}" y="14">{(i + 1) * 10} %</text>')
    return f'<svg width="170mm" height="14.5mm" viewBox="0 0 170 14.5">{"".join(out)}</svg>'


def geometry():
    return """<svg width="78mm" height="36mm" viewBox="0 0 78 36" fill="none" stroke="#000" stroke-width=".4">
<rect x=".5" y=".5" width="35" height="35"/><circle cx="18" cy="18" r="17.5"/><circle cx="18" cy="18" r="9"/>
<path d="M.5 .5 35.5 35.5M35.5 .5 .5 35.5M18 .5V35.5M.5 18H35.5"/>
<g fill="#000" stroke="none"><text x="40" y="6">Circle round?</text><text x="40" y="10.5">Lines without steps?</text>
<text x="40" y="15">Square 35 × 35 mm?</text><text x="40" y="22">An egg? Somebody</text>
<text x="40" y="26.5">mixed up normal</text><text x="40" y="31">and fine mode.</text></g></svg>"""


qr = subprocess.run(["qrencode", "-t", "SVG", "-m", "0", "-l", "M", "-o", "-", "https://linuxundich.de/"],
                    check=True, capture_output=True, text=True).stdout
qr = re.sub(r'(<svg )width="[^"]+" height="[^"]+"', r'\1width="20mm" height="20mm"', qr[qr.index("<svg"):])

icon = """<svg width="{0}mm" height="{0}mm" viewBox="0 0 22 22" fill="none" stroke="#000" stroke-width="1">
<rect x=".7" y=".7" width="20.6" height="20.6" rx="2.6"/><path d="M.7 5.6H21.3"/>
<g fill="#000" stroke="none"><circle cx="3.7" cy="3.2" r=".8"/><circle cx="6.5" cy="3.2" r=".8"/><circle cx="9.3" cy="3.2" r=".8"/></g>
<path d="M5 9.4 10 13.4 5 17.4M12.5 17.2H17.5" stroke-width="1.7"/></svg>"""

page = f"""<!doctype html><meta charset="utf-8"><title>The Official Linux Fax Test Page</title><style>
@page {{ size: A4; margin: 0 }}
* {{ box-sizing: border-box }}
body {{ margin: 0; width: 210mm; height: 296.5mm; padding: 16mm 20mm 14mm; position: relative; color: #000;
  font: 9.5pt/1.4 "IBM Plex Sans"; display: flex; flex-direction: column; gap: 7mm }}
.corner {{ position: absolute; width: 6mm; height: 6mm; background: #000 }}
header, footer {{ display: flex; align-items: center; gap: 6mm }}
header {{ border-bottom: .6mm solid; padding-bottom: 4mm }}
footer {{ border-top: .6mm solid; padding-top: 4mm; margin-top: auto }}
footer div {{ flex: 1 }}
h1 {{ font-size: 21pt; line-height: 1.12; margin: 0 0 1mm }}
h2 {{ font: 600 8.5pt "IBM Plex Mono"; letter-spacing: .12em; text-transform: uppercase; margin: 0 0 2.5mm;
  border-bottom: .3mm solid; padding-bottom: 1mm }}
p {{ margin: 0 }}
svg {{ display: block }} svg text {{ font: 3px "IBM Plex Mono"; stroke: none; fill: #000 }}
.columns {{ display: grid; grid-template-columns: 1fr 1fr; gap: 7mm 14mm }}
pre {{ font: 8.5pt/1.4 "IBM Plex Mono"; margin: 0; border: .4mm solid; border-radius: 2mm; padding: 2.5mm 3mm }}
.box {{ display: inline-block; width: 3.4mm; height: 3.4mm; border: .4mm solid; margin-right: 2.5mm; vertical-align: -.5mm }}
.mono {{ font: 11pt/1.5 "IBM Plex Mono" }}
.site {{ font: 700 14pt "IBM Plex Mono" }}
.fields {{ display: grid; grid-template-columns: repeat(3, 1fr); gap: 8mm }}
.fields span {{ border-bottom: .3mm solid; padding-bottom: .5mm }}
</style>
<i class="corner" style="left:8mm;top:8mm"></i><i class="corner" style="right:8mm;top:8mm"></i>
<i class="corner" style="left:8mm;bottom:8mm"></i><i class="corner" style="right:8mm;bottom:8mm"></i>
<header>{icon.format(22)}<div><h1>The Official Linux<br>Fax Test Page</h1>
<p>If you can read this, it is still 1994. Congratulations.</p></div></header>
<div class="fields"><span>From:</span><span>To:</span><span>Date:</span></div>
<section><h2>1 · Halftone ramp (a fax knows no gray)</h2>{halftone()}</section>
<section><h2>2 · Text size ladder</h2>
<p style="font-size:14pt"><b>14 pt</b> I use fax, by the way.</p>
<p style="font-size:11pt"><b>11 pt</b> It arrived on my machine. Unfortunately, as eleven blank pages.</p>
<p style="font-size:9pt"><b>9 pt</b> There are only two hard things in fax: the busy tone and explaining it to your children.</p>
<p style="font-size:7pt"><b>7 pt</b> /dev/null is not a fax number. Your health insurance may see this differently.</p>
<p style="font-size:5.5pt"><b>5.5 pt</b> Easy in fine mode. In normal mode, this line is mostly a decorative border.</p></section>
<div class="columns">
<section><h2>3 · Terminal, as a fax sees it</h2><pre>$ fax --send page.pdf
ATDT ... CONNECT 14400
beeeep krrrr dong dong

$ echo $?
0 (nobody was more surprised)</pre></section>
<section><h2>4 · Troubleshooting checklist</h2>
<p><i class="box"></i>Number has an area code</p><p><i class="box"></i>Other side is not a human</p>
<p><i class="box"></i>Switched T.38 off</p><p><i class="box"></i>Switched T.38 on again</p>
<p><i class="box"></i>Blamed systemd</p><p><i class="box"></i>Sent an e-mail instead</p></section>
<section><h2>5 · Resolution bars</h2>{resolution()}</section>
<section><h2>6 · Geometry</h2>{geometry()}</section></div>
<section><h2>7 · Special characters &amp; digits</h2>
<p class="mono">Ä Ö Ü ä ö ü ß € @ ~ / \\ | {{ }} [ ] &lt; &gt; 0O 1lI 5S 8B 2Z<br>0123456789 · 3 8 6 9 · 1 7</p></section>
<footer>{qr}<div><p class="site">linuxundich.de</p>
<p>Test page provided by Linux und Ich. Send it once in normal and once in fine mode, then compare.
Everything readable? Congratulations, you are ready for the tax office.</p></div></footer>"""

with tempfile.TemporaryDirectory() as folder:
    source = Path(folder) / "page.html"
    source.write_text(page)
    subprocess.run(["chromium", "--headless", "--disable-gpu", f"--user-data-dir={folder}/profile",
                    "--no-pdf-header-footer", f"--print-to-pdf={OUT}", source.as_uri()],
                   check=True, capture_output=True)
print(OUT)
