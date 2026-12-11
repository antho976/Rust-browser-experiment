#!/usr/bin/env python3
"""A page that asks where its boxes are: `bench/gen_reads.py BOXES READS [--change] > page.html`.

BOXES boxes in rows of ten, then a script that asks one box after another for its rectangle,
READS times in all. With `--change` it changes one box's height before each question, so
that every question finds the layout out of date: the case where nothing can be skipped.
The script's time is `script_ms` of `wisp --headless --stats`.
"""
import sys

boxes, reads = int(sys.argv[1]), int(sys.argv[2])
change = "--change" in sys.argv
print("<!doctype html><title>reads</title><style>.row{display:flex}.box{flex:1;height:10.4px;border:1px solid}</style><body>")
for row in range(boxes // 10):
    print("<div class=row>" + "".join(f"<div class=box id=b{row * 10 + i}></div>" for i in range(10)) + "</div>")
print(f"""<p id=out></p><script>
const boxes = document.querySelectorAll('.box');
let sum = 0;
for (let i = 0; i < {reads}; i++) {{
  {"boxes[(i * 7) % boxes.length].style.height = (10 + i % 5) + 'px';" if change else ""}
  sum += boxes[(i * 13) % boxes.length].getBoundingClientRect().top;
}}
document.getElementById('out').textContent = sum;
</script>""")
