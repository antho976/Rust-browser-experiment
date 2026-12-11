// A small single-page app with no framework: what phase 2 has to run. It loads its data with
// fetch, keeps state in one object, renders views from it, and reacts to clicks, typing, the
// address's #fragment and a timer.
"use strict";

class Store {
  constructor() {
    this.parts = [];
    this.filter = "";
    this.sort = { key: "name", down: false };
    this.ticks = 0;
    this.listeners = new Set();
  }
  subscribe(listener) { this.listeners.add(listener); }
  change(patch) {
    Object.assign(this, patch);
    for (const listener of this.listeners) listener(this);
  }
  get shown() {
    const needle = this.filter.trim().toLowerCase();
    const { key, down } = this.sort;
    const rows = this.parts.filter((part) => !needle || part.name.toLowerCase().includes(needle) || part.kind === needle);
    rows.sort((a, b) => (a[key] < b[key] ? -1 : a[key] > b[key] ? 1 : 0) * (down ? -1 : 1));
    return rows;
  }
}

const store = new Store();
const view = document.getElementById("view");
const money = (cents) => "$" + (cents / 100).toFixed(2);
const escapeHtml = (text) => text.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

const listParts = (state) => {
  const rows = state.shown;
  return {
    status: `${rows.length} of ${state.parts.length} parts`,
    head: ["name", "kind", "stock", "price"]
      .map((key) => `<th data-sort="${key}">${key}${state.sort.key === key ? (state.sort.down ? " ▼" : " ▲") : ""}</th>`)
      .join(""),
    body: rows
      .map((part) => `<tr data-id="${part.id}"><td>${escapeHtml(part.name)}</td><td><span class="tag">${part.kind}</span></td>` +
        `<td class="n">${part.stock}</td><td class="n">${money(part.price)}</td></tr>`)
      .join(""),
  };
};

const views = {
  list(state) {
    const { status, head, body } = listParts(state);
    return `<input id="filter" placeholder="Filter by name or kind" value="${escapeHtml(state.filter)}">` +
      `<span id="status">${status}</span>` +
      `<table><thead><tr id="head">${head}</tr></thead><tbody id="rows">${body}</tbody></table>`;
  },
  totals(state) {
    const byKind = new Map();
    for (const part of state.parts) {
      const sum = byKind.get(part.kind) ?? { count: 0, value: 0 };
      sum.count += part.stock;
      sum.value += part.stock * part.price;
      byKind.set(part.kind, sum);
    }
    const most = Math.max(1, ...[...byKind.values()].map((sum) => sum.value));
    const rows = [...byKind].sort(([a], [b]) => a.localeCompare(b))
      .map(([kind, sum]) => `<tr><td>${kind}</td><td class="n">${sum.count}</td><td class="n">${money(sum.value)}</td>` +
        `<td style="width:40%"><div class="bar" style="width:${Math.round(100 * sum.value / most)}%"></div></td></tr>`)
      .join("");
    return `<table id="totals"><thead><tr><th>kind</th><th>in stock</th><th>value</th><th></th></tr></thead><tbody>${rows}</tbody></table>`;
  },
  about(state) {
    return `<dl><dt>Parts loaded</dt><dd id="loaded">${state.parts.length}</dd>` +
      `<dt>Timer ticks</dt><dd id="ticks">${state.ticks}</dd>` +
      `<dt>Engine says</dt><dd id="engine">${[typeof Promise, typeof Map, typeof fetch, typeof requestAnimationFrame].join(" ")}</dd></dl>`;
  },
};

function current() {
  const name = location.hash.slice(1);
  return name in views ? name : "list";
}

let mounted = null;

function render(state) {
  const name = current();
  if (name === "list" && mounted === "list") {
    // The list is already on the page: change what differs and leave the text box, which the
    // person may be typing in, alone.
    const { status, head, body } = listParts(state);
    document.getElementById("status").textContent = status;
    document.getElementById("head").innerHTML = head;
    document.getElementById("rows").innerHTML = body;
  } else {
    view.innerHTML = views[name](state);
    mounted = name;
  }
  for (const link of document.querySelectorAll("#nav a")) {
    link.classList.toggle("on", link.dataset.view === name);
  }
  document.title = `Parts: ${name} (${state.shown.length})`;
}

store.subscribe(render);
window.addEventListener("hashchange", () => render(store));

// One listener each for clicks and typing: the views are replaced wholesale on every render.
view.addEventListener("click", (event) => {
  const header = event.target.closest("th[data-sort]");
  if (header) {
    const key = header.dataset.sort;
    store.change({ sort: { key, down: store.sort.key === key && !store.sort.down } });
  }
});
view.addEventListener("input", (event) => {
  if (event.target.id === "filter") store.change({ filter: event.target.value });
});
document.getElementById("nav").addEventListener("click", (event) => {
  const link = event.target.closest("a[data-view]");
  if (link) {
    event.preventDefault();
    location.hash = link.dataset.view;
  }
});

let timer = setInterval(() => {
  store.ticks += 1;
  const ticks = document.getElementById("ticks");
  if (ticks) ticks.textContent = String(store.ticks);
  if (store.ticks >= 5) clearInterval(timer);
}, 20);

async function load() {
  const response = await fetch("app.json");
  if (!response.ok) throw new Error(`app.json: ${response.status}`);
  const parts = await response.json();
  store.change({ parts });
}

load().catch((error) => {
  view.textContent = `Could not load the parts: ${error.message}`;
  document.title = "Parts (failed)";
});
