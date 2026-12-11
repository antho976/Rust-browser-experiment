// `Range`: a stretch of the tree between two points, and what scripts do with one. Mostly
// that is `createContextualFragment` (markup into nodes) and emptying or lifting out a run
// of nodes; the boundary arithmetic follows the DOM standard's own steps.
//
// Not there: a range does not move when the tree changes under it, and its rectangles are
// those of the element that holds it, not of the text it covers.
// Compiled the first time a page names `Range` or calls `document.createRange`.
(() => {
  "use strict";
  const lengthOf = (node) => (node.nodeType === 3 || node.nodeType === 8 ? node.data.length : node.childNodes.length);
  const indexOf = (node) => {
    let at = 0;
    for (let before = node.previousSibling; before; before = before.previousSibling) at++;
    return at;
  };
  // -1, 0 or 1: where the point (a, ao) stands against (b, bo).
  const compare = (a, ao, b, bo) => {
    if (a === b) return ao === bo ? 0 : ao < bo ? -1 : 1;
    const position = a.compareDocumentPosition(b);
    if (position & 2) return -compare(b, bo, a, ao); // b comes first
    if (position & 16) { // b is inside a
      let child = b;
      while (child.parentNode !== a) child = child.parentNode;
      if (indexOf(child) < ao) return 1;
    }
    return -1;
  };
  const rootOf = (node) => { while (node.parentNode) node = node.parentNode; return node; };

  class Range {
    constructor() {
      this.startContainer = this.endContainer = document;
      this.startOffset = this.endOffset = 0;
    }
    get collapsed() { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; }
    get commonAncestorContainer() {
      let node = this.startContainer;
      while (node && node !== this.endContainer && !node.contains(this.endContainer)) node = node.parentNode;
      return node;
    }
    setStart(node, offset) {
      this.startContainer = node;
      this.startOffset = offset;
      if (rootOf(node) !== rootOf(this.endContainer) || compare(node, offset, this.endContainer, this.endOffset) > 0) {
        this.endContainer = node;
        this.endOffset = offset;
      }
    }
    setEnd(node, offset) {
      this.endContainer = node;
      this.endOffset = offset;
      if (rootOf(node) !== rootOf(this.startContainer) || compare(node, offset, this.startContainer, this.startOffset) < 0) {
        this.startContainer = node;
        this.startOffset = offset;
      }
    }
    setStartBefore(node) { this.setStart(node.parentNode, indexOf(node)); }
    setStartAfter(node) { this.setStart(node.parentNode, indexOf(node) + 1); }
    setEndBefore(node) { this.setEnd(node.parentNode, indexOf(node)); }
    setEndAfter(node) { this.setEnd(node.parentNode, indexOf(node) + 1); }
    selectNode(node) {
      const at = indexOf(node);
      this.startContainer = this.endContainer = node.parentNode;
      this.startOffset = at;
      this.endOffset = at + 1;
    }
    selectNodeContents(node) {
      this.startContainer = this.endContainer = node;
      this.startOffset = 0;
      this.endOffset = lengthOf(node);
    }
    collapse(toStart = false) {
      if (toStart) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; }
      else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; }
    }
    cloneRange() {
      const copy = new Range();
      copy.startContainer = this.startContainer;
      copy.startOffset = this.startOffset;
      copy.endContainer = this.endContainer;
      copy.endOffset = this.endOffset;
      return copy;
    }
    detach() {}
    compareBoundaryPoints(how, other) {
      const mine = how === 0 || how === 3 ? [this.startContainer, this.startOffset] : [this.endContainer, this.endOffset];
      const theirs = how === 0 || how === 1 ? [other.startContainer, other.startOffset] : [other.endContainer, other.endOffset];
      return compare(mine[0], mine[1], theirs[0], theirs[1]);
    }
    comparePoint(node, offset) {
      if (compare(node, offset, this.startContainer, this.startOffset) < 0) return -1;
      return compare(node, offset, this.endContainer, this.endOffset) > 0 ? 1 : 0;
    }
    isPointInRange(node, offset) { return rootOf(node) === rootOf(this.startContainer) && this.comparePoint(node, offset) === 0; }
    intersectsNode(node) {
      if (rootOf(node) !== rootOf(this.startContainer)) return false;
      const parent = node.parentNode;
      if (!parent) return true;
      const at = indexOf(node);
      return compare(parent, at, this.endContainer, this.endOffset) < 0 && compare(parent, at + 1, this.startContainer, this.startOffset) > 0;
    }

    // The three ways to take what a range holds: "clone" leaves the tree alone, "extract"
    // moves it out, "delete" moves it out and gives nothing back.
    #take(how) {
      const fragment = document.createDocumentFragment();
      if (this.collapsed) return fragment;
      const { startContainer: first, startOffset, endContainer: last, endOffset } = this;
      const isText = (node) => node.nodeType === 3 || node.nodeType === 8;
      const slice = (node, from, to) => {
        const kept = node.data.slice(from, to);
        if (how !== "clone") node.data = node.data.slice(0, from) + node.data.slice(to);
        if (how === "delete") return;
        const copy = node.cloneNode(false);
        copy.data = kept;
        return copy;
      };
      if (first === last && isText(first)) {
        const piece = slice(first, startOffset, endOffset);
        if (piece) fragment.appendChild(piece);
        return fragment;
      }
      const common = this.commonAncestorContainer;
      const childToward = (node) => {
        if (node === common) return null;
        while (node.parentNode !== common) node = node.parentNode;
        return node;
      };
      const firstPartial = childToward(first);
      const lastPartial = childToward(last);
      const from = firstPartial ? indexOf(firstPartial) + 1 : startOffset;
      const to = lastPartial ? indexOf(lastPartial) : endOffset;
      const whole = [...common.childNodes].slice(from, to);
      // One side of a node the range only partly covers: the part inside it.
      const partial = (child, container, offset, tail) => {
        const inner = new Range();
        if (tail) { inner.setStart(container, offset); inner.setEnd(child, lengthOf(child)); }
        else { inner.setStart(child, 0); inner.setEnd(container, offset); }
        if (isText(child)) return slice(child, tail ? offset : 0, tail ? child.data.length : offset);
        const inside = inner.#take(how);
        if (how === "delete") return;
        const copy = child.cloneNode(false);
        copy.appendChild(inside);
        return copy;
      };
      const head = firstPartial && partial(firstPartial, first, startOffset, true);
      if (head) fragment.appendChild(head);
      for (const node of whole) {
        if (how === "clone") fragment.appendChild(node.cloneNode(true));
        else if (how === "extract") fragment.appendChild(node);
        else node.remove();
      }
      const tail = lastPartial && partial(lastPartial, last, endOffset, false);
      if (tail) fragment.appendChild(tail);
      if (how !== "clone") {
        if (firstPartial) { this.startContainer = common; this.startOffset = indexOf(firstPartial) + 1; }
        this.collapse(true);
      }
      return fragment;
    }
    cloneContents() { return this.#take("clone"); }
    extractContents() { return this.#take("extract"); }
    deleteContents() { this.#take("delete"); }
    insertNode(node) {
      const start = this.startContainer;
      if (start.nodeType === 3) {
        const rest = start.splitText ? start.splitText(this.startOffset) : (() => {
          const after = document.createTextNode(start.data.slice(this.startOffset));
          start.data = start.data.slice(0, this.startOffset);
          start.parentNode.insertBefore(after, start.nextSibling);
          return after;
        })();
        start.parentNode.insertBefore(node, rest);
      } else {
        start.insertBefore(node, start.childNodes[this.startOffset] || null);
      }
    }
    surroundContents(parent) {
      const inside = this.extractContents();
      this.insertNode(parent);
      parent.appendChild(inside);
      this.selectNode(parent);
    }
    createContextualFragment(markup) {
      const holder = document.createElement("template");
      holder.innerHTML = String(markup);
      const fragment = document.createDocumentFragment();
      fragment.append(...holder.content.childNodes);
      return fragment;
    }
    toString() {
      return this.cloneContents().textContent;
    }
    #element() {
      const node = this.commonAncestorContainer;
      return node && node.nodeType !== 1 ? node.parentElement : node;
    }
    getBoundingClientRect() {
      const element = this.#element();
      return element && !this.collapsed ? element.getBoundingClientRect() : new DOMRect(0, 0, 0, 0);
    }
    getClientRects() {
      const element = this.#element();
      return element && !this.collapsed ? [element.getBoundingClientRect()] : [];
    }
  }
  Object.assign(Range, { START_TO_START: 0, START_TO_END: 1, END_TO_END: 2, END_TO_START: 3 });
  Object.assign(Range.prototype, { START_TO_START: 0, START_TO_END: 1, END_TO_END: 2, END_TO_START: 3 });

  return { Range, document: { createRange: { value() { return new Range(); } } } };
})()
