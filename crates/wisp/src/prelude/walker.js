// TreeWalker and NodeIterator: walking a subtree in document order past a filter. Compiled
// the first time a page asks for one.
(() => {
  "use strict";
  const ACCEPT = 1, REJECT = 2, SKIP = 3;
  const judge = (walker, node) => {
    if (!((walker.whatToShow >>> 0) & (1 << (node.nodeType - 1)))) return SKIP;
    const filter = walker.filter;
    if (!filter) return ACCEPT;
    return Number(typeof filter === "function" ? filter(node) : filter.acceptNode(node));
  };
  const describe = (walker, root, whatToShow, filter) => Object.defineProperties(walker, {
    root: { value: root, enumerable: true },
    whatToShow: { value: whatToShow === undefined ? 0xFFFFFFFF : whatToShow >>> 0, enumerable: true },
    filter: { value: filter ?? null, enumerable: true },
  });

  class TreeWalker {
    constructor(root, whatToShow, filter) {
      describe(this, root, whatToShow, filter);
      this.currentNode = root;
    }
    parentNode() {
      let node = this.currentNode;
      while (node && node !== this.root) {
        node = node.parentNode;
        if (node && judge(this, node) === ACCEPT) return (this.currentNode = node);
      }
      return null;
    }
    #child(first) {
      let node = first ? this.currentNode.firstChild : this.currentNode.lastChild;
      while (node) {
        const verdict = judge(this, node);
        if (verdict === ACCEPT) return (this.currentNode = node);
        if (verdict === SKIP) {
          const child = first ? node.firstChild : node.lastChild;
          if (child) { node = child; continue; }
        }
        while (node) {
          const sibling = first ? node.nextSibling : node.previousSibling;
          if (sibling) { node = sibling; break; }
          const parent = node.parentNode;
          if (!parent || parent === this.root || parent === this.currentNode) return null;
          node = parent;
        }
      }
      return null;
    }
    firstChild() { return this.#child(true); }
    lastChild() { return this.#child(false); }
    #sibling(next) {
      let node = this.currentNode;
      if (node === this.root) return null;
      for (;;) {
        let sibling = next ? node.nextSibling : node.previousSibling;
        while (sibling) {
          node = sibling;
          const verdict = judge(this, node);
          if (verdict === ACCEPT) return (this.currentNode = node);
          sibling = next ? node.firstChild : node.lastChild;
          if (verdict === REJECT || !sibling) sibling = next ? node.nextSibling : node.previousSibling;
        }
        node = node.parentNode;
        if (!node || node === this.root) return null;
        if (judge(this, node) === ACCEPT) return null;
      }
    }
    nextSibling() { return this.#sibling(true); }
    previousSibling() { return this.#sibling(false); }
    previousNode() {
      let node = this.currentNode;
      while (node !== this.root) {
        let sibling = node.previousSibling;
        while (sibling) {
          node = sibling;
          let verdict = judge(this, node);
          while (verdict !== REJECT && node.lastChild) {
            node = node.lastChild;
            verdict = judge(this, node);
          }
          if (verdict === ACCEPT) return (this.currentNode = node);
          sibling = node.previousSibling;
        }
        if (node === this.root || !node.parentNode) return null;
        node = node.parentNode;
        if (judge(this, node) === ACCEPT) return (this.currentNode = node);
      }
      return null;
    }
    nextNode() {
      let node = this.currentNode;
      let verdict = ACCEPT;
      for (;;) {
        while (verdict !== REJECT && node.firstChild) {
          node = node.firstChild;
          verdict = judge(this, node);
          if (verdict === ACCEPT) return (this.currentNode = node);
        }
        let sibling = null;
        let up = node;
        while (up) {
          if (up === this.root) return null;
          sibling = up.nextSibling;
          if (sibling) break;
          up = up.parentNode;
        }
        if (!sibling) return null;
        node = sibling;
        verdict = judge(this, node);
        if (verdict === ACCEPT) return (this.currentNode = node);
      }
    }
  }

  // The nodes of a subtree one after another. For an iterator REJECT means SKIP.
  const after = (node, root) => {
    if (node.firstChild) return node.firstChild;
    for (; node && node !== root; node = node.parentNode) if (node.nextSibling) return node.nextSibling;
    return null;
  };
  const before = (node, root) => {
    if (node === root) return null;
    let previous = node.previousSibling;
    if (!previous) return node.parentNode;
    while (previous.lastChild) previous = previous.lastChild;
    return previous;
  };
  class NodeIterator {
    #reference; #beforeReference = true;
    constructor(root, whatToShow, filter) {
      describe(this, root, whatToShow, filter);
      this.#reference = root;
    }
    get referenceNode() { return this.#reference; }
    get pointerBeforeReferenceNode() { return this.#beforeReference; }
    nextNode() {
      let node = this.#reference;
      let beforeNode = this.#beforeReference;
      for (;;) {
        if (beforeNode) beforeNode = false;
        else if (!(node = after(node, this.root))) return null;
        if (judge(this, node) === ACCEPT) break;
      }
      this.#reference = node;
      this.#beforeReference = false;
      return node;
    }
    previousNode() {
      let node = this.#reference;
      let beforeNode = this.#beforeReference;
      for (;;) {
        if (!beforeNode) beforeNode = true;
        else if (!(node = before(node, this.root))) return null;
        if (judge(this, node) === ACCEPT) break;
      }
      this.#reference = node;
      this.#beforeReference = true;
      return node;
    }
    detach() {}
  }
  return { TreeWalker, NodeIterator };
})()
