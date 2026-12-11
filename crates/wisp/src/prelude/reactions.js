// Custom elements that come to life, and a `MutationObserver` that reports.
//
// Both are told what changed by the bindings themselves (`__blitz_reactions`), under the
// DOM's own functions: a page's polyfill that kept `Node.prototype.appendChild` from before
// still sets them off. Nothing is told until a page defines its first element or observes
// its first node. Compiled the first time a page names `customElements`, `MutationObserver`
// or extends `HTMLElement`.
//
// Not there: customized built-ins (`is="..."`), `adoptedCallback`, form-associated elements,
// and a change made through `element.style` or `classList` is not reported as an attribute.
(() => {
  "use strict";
  const candidates = __blitz_candidates;
  const createElement = Document.prototype.createElement;
  const failed = Symbol("failed");
  const taken = Symbol("taken");

  const definitions = new Map(); // name -> definition
  const constructors = new Map(); // constructor -> definition
  const waiting = new Map(); // name -> resolvers of whenDefined
  const states = new WeakMap(); // element -> its definition, or `failed`
  let building = 0;

  // An exception a page's callback throws is reported at once, as uncaught, and the next
  // callback still runs. (Not through `reportError`: pages replace the timer it uses.)
  const report = __blitz_report_error;
  const call = (element, callback, args) => {
    try { callback.apply(element, args); } catch (error) { report(error, "<" + element.localName + ">"); }
  };

  // What `new HTMLElement()` does, reached through `super()` of a custom element's class:
  // hand back the element being upgraded, or make one when the class was called with `new`.
  const construct = (target) => {
    const definition = target && constructors.get(target);
    if (!definition) throw new TypeError("Illegal constructor");
    const stack = definition.stack;
    let element;
    if (stack.length === 0) {
      building++;
      try { element = createElement.call(document, definition.name); } finally { building--; }
    } else {
      element = stack[stack.length - 1];
      if (element === taken) throw new TypeError("This element was already constructed.");
      stack[stack.length - 1] = taken;
    }
    Object.setPrototypeOf(element, target.prototype);
    states.set(element, definition);
    return element;
  };

  const upgrade = (element) => {
    if (states.has(element)) return;
    const definition = definitions.get(element.localName);
    if (!definition) return;
    definition.stack.push(element);
    try {
      const made = new definition.constructor();
      if (made !== element) throw new TypeError("The custom element constructor did not produce the element being upgraded.");
    } catch (error) {
      states.set(element, failed);
      report(error, "the constructor of <" + element.localName + ">");
      return;
    } finally {
      definition.stack.pop();
    }
    if (definition.attributeChanged) {
      for (const name of element.getAttributeNames()) {
        if (definition.observed.has(name)) call(element, definition.attributeChanged, [name, null, element.getAttribute(name), null]);
      }
    }
    if (definition.connected && element.isConnected) call(element, definition.connected, []);
  };

  // ---- MutationObserver
  const observers = new Set(); // those that watch at least one node
  const inner = new WeakMap(); // observer -> { callback, targets: Map(node -> options), records }
  let scheduled = false;
  const deliver = () => {
    scheduled = false;
    for (const observer of [...observers]) {
      const mine = inner.get(observer);
      if (!mine.records.length) continue;
      const records = mine.records;
      mine.records = [];
      try { mine.callback.call(observer, records, observer); } catch (error) { report(error, "a MutationObserver"); }
    }
  };
  const record = (type, target, fill) => {
    for (const observer of observers) {
      const mine = inner.get(observer);
      for (const [node, options] of mine.targets) {
        if (node !== target && !(options.subtree && node.contains(target))) continue;
        if (!options[type]) continue;
        if (type === "attributes" && options.attributeFilter && !options.attributeFilter.includes(fill.attributeName)) continue;
        const entry = {
          type, target, addedNodes: [], removedNodes: [], previousSibling: null, nextSibling: null,
          attributeName: null, attributeNamespace: null, oldValue: null, ...fill,
        };
        if (!options[type === "attributes" ? "attributeOldValue" : "characterDataOldValue"]) entry.oldValue = null;
        mine.records.push(entry);
        if (!scheduled) { scheduled = true; queueMicrotask(deliver); }
        break;
      }
    }
  };
  class MutationObserver {
    constructor(callback) {
      if (typeof callback !== "function") throw new TypeError("MutationObserver needs a function");
      inner.set(this, { callback, targets: new Map(), records: [] });
    }
    observe(target, options = {}) {
      const wanted = {
        childList: !!options.childList,
        subtree: !!options.subtree,
        attributes: options.attributes ?? (options.attributeOldValue !== undefined || options.attributeFilter !== undefined),
        attributeOldValue: !!options.attributeOldValue,
        attributeFilter: options.attributeFilter ? [...options.attributeFilter].map(String) : null,
        characterData: options.characterData ?? options.characterDataOldValue !== undefined,
        characterDataOldValue: !!options.characterDataOldValue,
      };
      if (!wanted.childList && !wanted.attributes && !wanted.characterData) {
        throw new TypeError("The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.");
      }
      inner.get(this).targets.set(target, wanted);
      observers.add(this);
      watch();
    }
    disconnect() {
      const mine = inner.get(this);
      mine.targets.clear();
      mine.records = [];
      observers.delete(this);
    }
    takeRecords() {
      const mine = inner.get(this);
      const records = mine.records;
      mine.records = [];
      return records;
    }
  }

  // ---- What the bindings tell
  const told = (changes) => {
    const custom = definitions.size > 0;
    const watched = observers.size > 0;
    for (let at = 0; at < changes.length; at++) {
      const change = changes[at];
      switch (change[0]) {
        case "made":
          if (custom && !building) for (const element of candidates(change[1])) upgrade(element);
          break;
        case "added": {
          const [, parent, nodes, reported] = change;
          if (watched && !reported) record("childList", parent, { addedNodes: nodes });
          if (!custom) break;
          const connected = parent.isConnected;
          // An element that joins a tree outside the page stays as it is until the tree
          // joins the page: what a script moves about inside a `<template>` is not alive.
          // (A shadow tree is outside the page to the bindings, and alive.)
          let alive = connected;
          if (!alive) {
            const root = parent.getRootNode();
            alive = root.nodeType === 11 && root.host != null;
          }
          for (const node of nodes) {
            for (const element of candidates(node)) {
              const state = states.get(element);
              if (state === undefined) { if (alive) upgrade(element); }
              else if (state !== failed && connected && state.connected) call(element, state.connected, []);
            }
          }
          break;
        }
        case "removed": {
          const [, parent, nodes, connected] = change;
          if (watched) {
            // Children replaced in one step are one record: what went and what came.
            const next = changes[at + 1];
            const came = next && next[0] === "added" && next[1] === parent ? next[2] : null;
            record("childList", parent, came ? { removedNodes: nodes, addedNodes: came } : { removedNodes: nodes });
            if (came) next[3] = true;
          }
          if (!custom || !connected) break;
          for (const node of nodes) {
            for (const element of candidates(node)) {
              const state = states.get(element);
              if (state && state !== failed && state.disconnected) call(element, state.disconnected, []);
            }
          }
          break;
        }
        case "attribute": {
          const [, element, name, old] = change;
          if (watched) record("attributes", element, { attributeName: name, oldValue: old });
          const state = custom && states.get(element);
          if (state && state !== failed && state.attributeChanged && state.observed.has(name)) {
            call(element, state.attributeChanged, [name, old, element.getAttribute(name), null]);
          }
          break;
        }
        case "text":
          if (watched) record("characterData", change[1], { oldValue: change[2] });
          break;
      }
    }
  };
  let watching = false;
  const watch = () => {
    if (!watching) { watching = true; __blitz_reactions(told); }
  };

  // ---- The registry
  const reserved = new Set([
    "annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format",
    "font-face-name", "missing-glyph",
  ]);
  let making = false;
  class CustomElementRegistry {
    constructor() { if (!making) throw new TypeError("Illegal constructor"); }
    define(name, constructor) {
      name = String(name);
      if (typeof constructor !== "function") throw new TypeError("The element's constructor is not a function.");
      if (!/^[a-z][^A-Z\s/>]*-[^A-Z\s/>]*$/.test(name) || reserved.has(name)) {
        throw new DOMException("'" + name + "' is not a valid custom element name", "SyntaxError");
      }
      if (definitions.has(name)) throw new DOMException("'" + name + "' has already been defined", "NotSupportedError");
      if (constructors.has(constructor)) throw new DOMException("This constructor has already been used with this registry", "NotSupportedError");
      const prototype = constructor.prototype;
      const method = (key) => (typeof prototype[key] === "function" ? prototype[key] : undefined);
      const attributeChanged = method("attributeChangedCallback");
      const definition = {
        name, constructor, stack: [],
        connected: method("connectedCallback"),
        disconnected: method("disconnectedCallback"),
        attributeChanged,
        observed: new Set(attributeChanged ? [...(constructor.observedAttributes || [])].map(String) : []),
      };
      definitions.set(name, definition);
      constructors.set(constructor, definition);
      watch();
      // The ones already in the page, in the order they stand in it.
      for (const element of document.querySelectorAll(CSS.escape(name))) upgrade(element);
      for (const resolve of waiting.get(name) || []) resolve(constructor);
      waiting.delete(name);
    }
    get(name) { return definitions.get(String(name))?.constructor; }
    getName(constructor) { return constructors.get(constructor)?.name ?? null; }
    whenDefined(name) {
      name = String(name);
      const definition = definitions.get(name);
      if (definition) return Promise.resolve(definition.constructor);
      return new Promise((resolve) => { waiting.set(name, [...(waiting.get(name) || []), resolve]); });
    }
    upgrade(root) { for (const element of candidates(root)) upgrade(element); }
  }
  making = true;
  const customElements = new CustomElementRegistry();
  making = false;

  return { customElements, CustomElementRegistry, MutationObserver, construct };
})()
