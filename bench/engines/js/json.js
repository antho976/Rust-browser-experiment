// A large answer from a server: parse it, walk it, write it back.
(function () {
  const rows = [];
  for (let i = 0; i < 60000; i++) {
    rows.push({ id: i, name: "row " + i, kind: ["a", "b", "c"][i % 3], stock: i % 500, price: i / 7, on: i % 2 === 0, tags: [i, i + 1] });
  }
  const text = JSON.stringify({ rows });
  let total = 0;
  for (let round = 0; round < 4; round++) {
    const data = JSON.parse(text);
    for (const row of data.rows) total += row.stock + row.tags[1] + (row.on ? 1 : 0);
    total += JSON.stringify(data).length;
  }
  return total;
})()
