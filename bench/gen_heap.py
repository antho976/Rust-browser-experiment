#!/usr/bin/env python3
"""A page whose script keeps many objects and throws many away:
`bench/gen_heap.py KEPT THROWN > page.html`.

KEPT objects that point at one another at random and stay alive, then THROWN short-lived
ones made while they do: what a large page that keeps working costs the script engine's
garbage collector. Read `gc_collections` and `gc_ms` of `wisp --headless --stats`.
"""
import sys

kept, thrown = int(sys.argv[1]), int(sys.argv[2])
print(f"""<!doctype html><title>heap</title><p id=out></p><script>
let seed = 12345;
const random = () => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff;
const kept = [];
for (let i = 0; i < {kept}; i++) kept.push({{ id: i, name: 'n' + (i % 1000), next: null, other: null, list: i % 16 ? null : [] }});
for (let i = 0; i < kept.length; i++) {{
  kept[i].next = kept[(random() * kept.length) | 0];
  kept[i].other = kept[(random() * kept.length) | 0];
  if (kept[i].list) kept[i].list.push(kept[(random() * kept.length) | 0], () => kept[i]);
}}
let sum = 0;
for (let i = 0; i < {thrown}; i++) {{
  const made = {{ at: i, from: kept[i % kept.length], pair: [i, i + 1] }};
  sum += made.pair[1] - made.at + (made.from.next.id & 1);
}}
document.getElementById('out').textContent = sum;
</script>""")
