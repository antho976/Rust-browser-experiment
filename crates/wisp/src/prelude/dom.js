// Members of nodes and elements that are long to write and seldom called. Compiled the first
// time a page uses one of them.
(() => {
  "use strict";
  const place = (element, position, nodes) => {
    const parent = element.parentNode;
    switch (String(position).toLowerCase()) {
      case "beforebegin": for (const node of nodes) parent?.insertBefore(node, element); break;
      case "afterbegin": { const first = element.firstChild; for (const node of nodes) element.insertBefore(node, first); break; }
      case "beforeend": for (const node of nodes) element.appendChild(node); break;
      case "afterend": { const next = element.nextSibling; for (const node of nodes) parent?.insertBefore(node, next); break; }
      default: throw new DOMException("The value provided ('" + position + "') is not one of 'beforebegin', 'afterbegin', 'beforeend', or 'afterend'.", "SyntaxError");
    }
  };
  const element = {
    insertAdjacentHTML(position, html) {
      // Parsed as the children of the element the new nodes will sit in.
      const inside = /^(afterbegin|beforeend)$/i.test(String(position)) ? this : this.parentNode;
      const holder = document.createElement(inside && inside.tagName ? inside.tagName : "div");
      holder.innerHTML = String(html);
      place(this, position, [...holder.childNodes]);
    },
    insertAdjacentElement(position, element) { place(this, position, [element]); return element; },
    insertAdjacentText(position, text) { place(this, position, [document.createTextNode(String(text))]); },
  };
  // Where one node stands to another.
  const node = {
    compareDocumentPosition(other) {
      if (other === this) return 0;
      const path = (node) => { const up = []; for (; node; node = node.parentNode) up.unshift(node); return up; };
      const mine = path(this);
      const theirs = path(other);
      if (mine[0] !== theirs[0]) return 1 | 32 | 4;
      let at = 0;
      while (at < mine.length && at < theirs.length && mine[at] === theirs[at]) at++;
      if (at === mine.length) return 16 | 4;
      if (at === theirs.length) return 8 | 2;
      for (let node = mine[at].nextSibling; node; node = node.nextSibling) if (node === theirs[at]) return 4;
      return 2;
    },
    isSameNode(other) { return other === this; },
    isEqualNode(other) {
      return !!other && (other === this || (other.nodeType === this.nodeType && (this.nodeType === 1 ? other.outerHTML === this.outerHTML : other.nodeValue === this.nodeValue)));
    },
    normalize() {},
  };
  // There is one document. What `createHTMLDocument` gives back is a stand-in that makes its
  // nodes in the real one and keeps a small tree of its own, which is what a script that
  // wants "somewhere else to parse into" uses it for.
  const standIn = (title) => {
    const html = document.createElement("html");
    const head = html.appendChild(document.createElement("head"));
    const body = html.appendChild(document.createElement("body"));
    const made = {
      documentElement: html, head, body, nodeType: 9, title: String(title ?? ""), defaultView: null,
      implementation: null,
      querySelector: (selector) => html.querySelector(selector),
      querySelectorAll: (selector) => html.querySelectorAll(selector),
      getElementById: (id) => html.querySelector("#" + CSS.escape(String(id))),
    };
    for (const name of ["createElement", "createElementNS", "createTextNode", "createComment", "createDocumentFragment", "importNode", "adoptNode"]) {
      made[name] = (...args) => document[name](...args);
    }
    return made;
  };
  // `document.all`: every element, in an object that says it is `undefined` (the engine's
  // own oddity for exactly this). One object for the page, so it compares equal to itself.
  let all = null;
  const everything = {
    get length() { return document.querySelectorAll("*").length; },
    item(index) { return document.querySelectorAll("*")[index] ?? null; },
    namedItem(name) { return document.getElementById(name) ?? document.getElementsByName(name)[0] ?? null; },
    [Symbol.iterator]() { return document.querySelectorAll("*")[Symbol.iterator](); },
    get [Symbol.toStringTag]() { return "HTMLAllCollection"; },
  };
  const whole = {
    get implementation() { return { hasFeature: () => true, createHTMLDocument: standIn }; },
    get all() { return all ??= __blitz_html_dda(everything); },
  };
  // The document that what a `<template>` holds belongs to. Nothing in it is alive: an
  // element it makes is no custom element, and no script of it runs. It has no tree of its
  // own; a page asks it only to make things (Polymer makes its `<dom-if>` and its fragments
  // here, and counts on them staying as they were written).
  const make = __blitz_inert;
  const inert = Object.create(Document.prototype, Object.getOwnPropertyDescriptors({
    get nodeType() { return 9; },
    get nodeName() { return "#document"; },
    get defaultView() { return null; },
    get ownerDocument() { return null; },
    get parentNode() { return null; },
    get isConnected() { return false; },
    get documentElement() { return null; },
    get head() { return null; },
    get body() { return null; },
    get firstChild() { return null; },
    get childNodes() { return []; },
    get implementation() { return whole.implementation; },
    createElement(name) { return make("element", null, String(name)); },
    createElementNS(namespace, name) { return make("element", namespace ?? "", String(name)); },
    createDocumentFragment() { return make("fragment"); },
    createTextNode(text) { return document.createTextNode(text); },
    createComment(text) { return document.createComment(text); },
    importNode(node, deep = false) { return make("clone", node, deep); },
    adoptNode(node) { node.parentNode?.removeChild(node); return node; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    getElementById() { return null; },
    contains() { return false; },
  }));
  // `new Audio()` is an `<audio>` that is not in the page. Nothing plays yet: it can be asked
  // to, and says it cannot.
  const Audio = function Audio(src) {
    const audio = document.createElement("audio");
    audio.setAttribute("preload", "auto");
    if (src !== undefined) audio.setAttribute("src", String(src));
    return Object.assign(audio, {
      load() {}, pause() {}, canPlayType() { return ""; },
      play() { return Promise.reject(new DOMException("No sound plays yet", "NotSupportedError")); },
    });
  };
  return {
    Audio,
    __blitz_inert_document: inert,
    element: Object.getOwnPropertyDescriptors(element),
    node: Object.getOwnPropertyDescriptors(node),
    document: Object.getOwnPropertyDescriptors(whole),
  };
})()
