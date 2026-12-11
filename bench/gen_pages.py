#!/usr/bin/env python3
"""Write the generated corpus pages into bench/out/pages.

The pages are made here, from a fixed seed, so every machine measures the same bytes and no
site's content sits in the repo. Each one leans on a different part of the engine:

  article  long text: headings, links, lists, code (text shaping and inline layout)
  table    a 2,000-row table (table layout, many small boxes)
  cards    600 flex/grid cards with inline SVG, borders and shadows (box layout and paint)
  app      a page its script builds: fetch, state, innerHTML, events, a timer (JavaScript)
"""
import json
import random
from pathlib import Path

WORDS = """time memory engine layout paint frame style parse fetch cache thread budget page
pixel glyph font shape box flex grid table node tree event loop timer queue stream buffer
decode render scroll input idle wake cost small fast lean quiet steady careful measured the a of
and to in is that it for as with on by this from or be at which not are was but have""".split()


def sentence(rng, lo=6, hi=22):
    n = rng.randint(lo, hi)
    words = [rng.choice(WORDS) for _ in range(n)]
    return " ".join(words).capitalize() + "."


def paragraph(rng):
    parts = []
    for _ in range(rng.randint(3, 7)):
        s = sentence(rng)
        if rng.random() < 0.3:
            w = s.split()
            i = rng.randrange(len(w))
            w[i] = f'<a href="#s{rng.randint(1, 60)}">{w[i]}</a>'
            s = " ".join(w)
        parts.append(s)
    return "<p>" + " ".join(parts) + "</p>"


HEAD = """<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>{title}</title>
<style>
{css}
</style>
"""


def article(rng):
    css = """body { font: 16px/1.6 serif; color: #202122; margin: 0; }
main { max-width: 46em; margin: 0 auto; padding: 2em 1.5em; }
h1 { font-size: 2.2em; border-bottom: 1px solid #a2a9b1; }
h2 { font-size: 1.5em; margin-top: 1.6em; border-bottom: 1px solid #c8ccd1; }
a { color: #3366cc; text-decoration: none; }
pre { background: #f8f9fa; border: 1px solid #eaecf0; padding: 1em; overflow: auto; font: 13px/1.4 monospace; }
ul { padding-left: 1.6em; }
aside { float: right; width: 16em; margin: 0 0 1em 1.5em; padding: 1em; border: 1px solid #a2a9b1; background: #f8f9fa; font: 13px/1.5 sans-serif; }
"""
    out = [HEAD.format(title="Article", css=css), "<main><h1>A long article</h1>"]
    out.append("<aside><b>At a glance</b><br>" + "<br>".join(sentence(rng, 3, 6) for _ in range(8)) + "</aside>")
    for s in range(1, 61):
        out.append(f'<h2 id="s{s}">{sentence(rng, 2, 5)[:-1]}</h2>')
        for _ in range(rng.randint(3, 6)):
            out.append(paragraph(rng))
        if s % 4 == 0:
            out.append("<ul>" + "".join(f"<li>{sentence(rng)}</li>" for _ in range(6)) + "</ul>")
        if s % 6 == 0:
            code = "\n".join("    " * rng.randint(0, 3) + " ".join(rng.choice(WORDS) for _ in range(rng.randint(2, 8))) for _ in range(12))
            out.append(f"<pre>{code}</pre>")
    out.append("</main>")
    return "\n".join(out)


def table(rng):
    css = """body { font: 13px/1.4 sans-serif; margin: 1em; color: #222; }
table { border-collapse: collapse; width: 100%; }
th, td { border: 1px solid #ddd; padding: 4px 8px; text-align: left; }
th { background: #f3f3f3; position: sticky; top: 0; }
tr:nth-child(even) td { background: #fafafa; }
td.n { text-align: right; font-variant-numeric: tabular-nums; }
"""
    out = [HEAD.format(title="Table", css=css), "<table><thead><tr><th>#</th><th>Name</th><th>Kind</th><th>Note</th><th>Count</th><th>Share</th></tr></thead><tbody>"]
    for i in range(1, 2001):
        out.append(
            f"<tr><td class=n>{i}</td><td><a href='#r{i}'>{rng.choice(WORDS)}-{rng.choice(WORDS)}</a></td>"
            f"<td>{rng.choice(WORDS)}</td><td>{sentence(rng, 3, 9)}</td>"
            f"<td class=n>{rng.randint(0, 99999)}</td><td class=n>{rng.random() * 100:.1f}%</td></tr>"
        )
    out.append("</tbody></table>")
    return "\n".join(out)


def cards(rng):
    css = """body { font: 14px/1.45 sans-serif; margin: 0; background: #f0f2f5; color: #1c1e21; }
header { display: flex; align-items: center; gap: 1em; padding: 0.8em 1.5em; background: #fff; border-bottom: 1px solid #ddd; }
header nav { display: flex; gap: 1em; margin-left: auto; }
.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 16px; padding: 24px; }
.card { display: flex; flex-direction: column; background: #fff; border-radius: 10px; box-shadow: 0 1px 4px rgba(0,0,0,.15); overflow: hidden; }
.thumb { height: 110px; display: flex; align-items: center; justify-content: center; }
.body { padding: 12px; display: flex; flex-direction: column; gap: 6px; }
.meta { display: flex; justify-content: space-between; color: #65676b; font-size: 12px; }
.tag { border: 1px solid #ccd0d5; border-radius: 99px; padding: 0 8px; }
h3 { margin: 0; font-size: 15px; }
"""
    out = [HEAD.format(title="Cards", css=css), "<header><b>Cards</b><nav><a href=#>One</a><a href=#>Two</a><a href=#>Three</a></nav></header><div class=grid>"]
    for i in range(600):
        hue = rng.randint(0, 359)
        r = rng.randint(14, 34)
        svg = (
            f'<svg width="64" height="64" viewBox="0 0 64 64"><circle cx="32" cy="32" r="{r}" fill="hsl({hue} 70% 45%)"/>'
            f'<path d="M12 44 L32 {rng.randint(8, 24)} L52 44 Z" fill="rgba(255,255,255,.75)"/></svg>'
        )
        out.append(
            f'<div class=card><div class=thumb style="background:hsl({hue} 60% 88%)">{svg}</div>'
            f"<div class=body><h3>{sentence(rng, 2, 5)[:-1]}</h3><div>{sentence(rng, 8, 16)}</div>"
            f"<div class=meta><span class=tag>{rng.choice(WORDS)}</span><span>{rng.randint(1, 999)} views</span></div></div></div>"
        )
    out.append("</div>")
    return "\n".join(out)


def parts(rng):
    """The data the script-driven page (`pages/app.html`) fetches: 400 rows."""
    kinds = ["bolt", "gear", "panel", "valve", "sensor", "cable"]
    return [{"id": i, "name": " ".join(rng.choice(WORDS) for _ in range(2)).title() + f" {i}",
             "kind": rng.choice(kinds), "stock": rng.randint(0, 500), "price": rng.randint(50, 90000)}
            for i in range(1, 401)]


def main():
    out = Path(__file__).parent / "out" / "pages"
    out.mkdir(parents=True, exist_ok=True)
    for name, make in (("article", article), ("table", table), ("cards", cards)):
        (out / f"{name}.html").write_text(make(random.Random(f"wisp-{name}")), encoding="utf-8")
    static = Path(__file__).parent / "pages"
    for name in ("hello.html", "app.html", "app.js"):
        (out / name).write_text((static / name).read_text(encoding="utf-8"), encoding="utf-8")
    (out / "app.json").write_text(json.dumps(parts(random.Random("wisp-app"))), encoding="utf-8")
    for f in sorted(out.glob("*.html")):
        print(f"{f.name:14} {f.stat().st_size / 1024:8.1f} KiB")


if __name__ == "__main__":
    main()
