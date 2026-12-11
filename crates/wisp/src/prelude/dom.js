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
  // There is one document that is drawn and whose scripts run. Any other a script can get
  // hold of is one of these: what `createHTMLDocument` and `DOMParser` give back, and the
  // one that what a `<template>` holds belongs to. It makes its nodes where the real one
  // does, but nothing in it is alive: an element it makes or holds is no custom element
  // and no script of it runs, until a script moves it into the page (Polymer makes its
  // `<dom-if>` and its fragments in the template's, and counts on them staying as they
  // were written; Turbo reads the next page into one and moves its body over). Its tree is
  // the `<html>` element it was given, if it was given one.
  const make = __blitz_inert;
  const roots = new WeakMap(); // such a document -> its <html>, or whatever its root is
  const under = (doc, name) => {
    const root = roots.get(doc);
    return root ? [...root.children].find((child) => child.localName === name) ?? null : null;
  };
  const other = Object.create(Document.prototype, Object.getOwnPropertyDescriptors({
    get nodeType() { return 9; },
    get nodeName() { return "#document"; },
    get defaultView() { return null; },
    get ownerDocument() { return null; },
    get parentNode() { return null; },
    get parentElement() { return null; },
    get isConnected() { return true; },
    get readyState() { return "complete"; },
    get contentType() { return "text/html"; },
    get URL() { return "about:blank"; },
    get documentURI() { return "about:blank"; },
    get baseURI() { return document.baseURI; },
    get documentElement() { return roots.get(this) ?? null; },
    get head() { return under(this, "head"); },
    get body() { return under(this, "body"); },
    get title() { return roots.get(this)?.querySelector("title")?.textContent.trim() ?? ""; },
    set title(value) {
      let title = roots.get(this)?.querySelector("title");
      if (!title && this.head) title = this.head.appendChild(make("element", null, "title"));
      if (title) title.textContent = String(value);
    },
    get firstChild() { return roots.get(this) ?? null; },
    get lastChild() { return roots.get(this) ?? null; },
    get firstElementChild() { return roots.get(this) ?? null; },
    get childElementCount() { return roots.has(this) ? 1 : 0; },
    get childNodes() { return roots.has(this) ? [roots.get(this)] : []; },
    get children() { return roots.has(this) ? [roots.get(this)] : []; },
    get implementation() { return whole.implementation; },
    get scripts() { return this.querySelectorAll("script"); },
    get forms() { return this.querySelectorAll("form"); },
    get images() { return this.querySelectorAll("img"); },
    get links() { return this.querySelectorAll("a[href], area[href]"); },
    createElement(name) { return make("element", null, String(name)); },
    createElementNS(namespace, name) { return make("element", namespace ?? "", String(name)); },
    createDocumentFragment() { return make("fragment"); },
    createTextNode(text) { return document.createTextNode(text); },
    createComment(text) { return document.createComment(text); },
    importNode(node, deep = false) { return make("clone", node, deep); },
    adoptNode(node) { node.parentNode?.removeChild(node); return node; },
    appendChild(node) {
      if (roots.has(this)) throw new DOMException("A document holds one element.", "HierarchyRequestError");
      node.parentNode?.removeChild(node);
      roots.set(this, node);
      make("root", node, this);
      return node;
    },
    append(node) { this.appendChild(node); },
    removeChild(node) {
      if (roots.get(this) !== node) throw new DOMException("The node is not a child of this document.", "NotFoundError");
      roots.delete(this);
      make("unroot", node);
      return node;
    },
    cloneNode(deep = false) {
      const root = roots.get(this);
      return documentOf(deep && root ? make("clone", root, true) : undefined);
    },
    contains(node) { return node === this || (roots.get(this)?.contains(node) ?? false); },
    querySelector(selector) {
      const root = roots.get(this);
      if (!root) return null;
      return root.matches(selector) ? root : root.querySelector(selector);
    },
    querySelectorAll(selector) {
      const root = roots.get(this);
      if (!root) return [];
      return [...(root.matches(selector) ? [root] : []), ...root.querySelectorAll(selector)];
    },
    getElementById(id) { return this.querySelector("#" + CSS.escape(String(id))); },
    getElementsByTagName(name) { return this.querySelectorAll(String(name)); },
    getElementsByClassName(names) { return this.querySelectorAll(String(names).trim().split(/\s+/).map((name) => "." + CSS.escape(name)).join("")); },
    getElementsByName(name) { return this.querySelectorAll('[name="' + CSS.escape(String(name)) + '"]'); },
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return true; },
  }));
  const documentOf = (root) => {
    const made = Object.create(other);
    if (root) {
      roots.set(made, root);
      make("root", root, made);
    }
    return made;
  };
  const inert = documentOf();
  const emptyPage = (title) => {
    const html = make("element", null, "html");
    const head = html.appendChild(make("element", null, "head"));
    html.appendChild(make("element", null, "body"));
    if (title !== undefined) head.appendChild(make("element", null, "title")).textContent = String(title);
    return documentOf(html);
  };
  // `DOMParser`: markup read into a document of that kind. Read as a whole page (`<html>`,
  // `<head>` and `<body>` are there whether the text had them or not), with the attributes
  // of its `<html>` tag, which the parser drops, put back. **XML is read by the HTML
  // parser**: there is no XML parser yet, so names lose their case and an empty element
  // must be closed the long way.
  class DOMParser {
    parseFromString(text, type) {
      text = String(text);
      if (type === "text/html") {
        const html = make("element", null, "html");
        html.innerHTML = text;
        const tag = /<html(\s[^>]*)>/i.exec(text);
        if (tag) {
          const holder = make("element", null, "div");
          holder.innerHTML = "<div" + tag[1] + "></div>";
          for (const attribute of holder.firstChild?.attributes ?? []) html.setAttribute(attribute.name, attribute.value);
        }
        return documentOf(html);
      }
      if (!["text/xml", "application/xml", "application/xhtml+xml", "image/svg+xml"].includes(type)) {
        throw new TypeError("DOMParser.parseFromString: '" + type + "' is not a kind of document it reads");
      }
      const holder = make("element", null, "div");
      holder.innerHTML = text.replace(/^\s*<\?xml[^>]*\?>/, "").replace(/<!DOCTYPE[^>]*>/i, "");
      const root = holder.firstElementChild;
      if (root) holder.removeChild(root);
      return documentOf(root ?? undefined);
    }
  }
  const escaped = (text) => text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  class XMLSerializer {
    serializeToString(node) {
      switch (node.nodeType) {
        case 1: return node.outerHTML;
        case 3: return escaped(node.data);
        case 8: return "<!--" + node.data + "-->";
        case 9: return node.documentElement ? node.documentElement.outerHTML : "";
        default: return [...node.childNodes].map((child) => this.serializeToString(child)).join("");
      }
    }
  }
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
    get implementation() { return { hasFeature: () => true, createHTMLDocument: emptyPage }; },
    get all() { return all ??= __blitz_html_dda(everything); },
  };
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
    DOMParser,
    XMLSerializer,
    element: Object.getOwnPropertyDescriptors(element),
    node: Object.getOwnPropertyDescriptors(node),
    document: Object.getOwnPropertyDescriptors(whole),
  };
})()
