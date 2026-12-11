// What page scripts mostly do: make objects, call methods, walk arrays, fill maps.
(function () {
  class Part {
    constructor(id) { this.id = id; this.name = "part " + id; this.price = (id * 7919) % 1000; this.tags = [id % 7, id % 11]; }
    total(count) { return this.price * count; }
  }
  const parts = [];
  for (let i = 0; i < 200000; i++) parts.push(new Part(i));
  parts.sort((a, b) => a.price - b.price || a.id - b.id);
  const byTag = new Map();
  for (const part of parts) {
    for (const tag of part.tags) {
      let list = byTag.get(tag);
      if (!list) byTag.set(tag, (list = []));
      list.push(part);
    }
  }
  const cheap = parts.filter((part) => part.price < 100).map((part) => part.total(3));
  let sum = cheap.reduce((a, b) => a + b, 0);
  const counter = (() => { let n = 0; return () => ++n; })();
  for (let i = 0; i < 2000000; i++) sum += counter() & 3;
  const seen = new Set();
  for (const part of parts) seen.add(part.name.length);
  return sum + byTag.size + seen.size;
})()
