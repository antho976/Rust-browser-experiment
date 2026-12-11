// Text work: split, replace, search with regular expressions, build markup.
(function () {
  const words = ["quiet", "valve", "fast", "gear", "lean", "panel", "cable", "sensor", "bolt", "frame"];
  let text = "";
  for (let i = 0; i < 120000; i++) text += words[(i * 7) % 10] + (i % 13 === 0 ? ". " : " ");
  let total = 0;
  for (const sentence of text.split(". ")) total += sentence.trim().split(/\s+/).length;
  total += text.replace(/gear|bolt/g, (word) => word.toUpperCase()).length;
  total += (text.match(/\b[a-z]+l[a-z]*\b/g) || []).length;
  const rows = [];
  for (let i = 0; i < 40000; i++) rows.push(`<tr><td>${i}</td><td class="${words[i % 10]}">${words[(i * 3) % 10]}</td></tr>`);
  total += rows.join("").length + encodeURIComponent(text.slice(0, 20000)).length;
  return total;
})()
