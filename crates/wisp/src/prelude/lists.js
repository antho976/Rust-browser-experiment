// `classList` and `relList`: a DOMTokenList each, the words of one attribute. One list is
// made for an element and kept, with its methods on a prototype: the bindings' own
// `classList` made an object and ten functions every time it was read.
//
// Not there: `classList[0]` (use `item`).
// Compiled the first time a page reads one of them.
(() => {
  "use strict";
  let making = false;
  const check = (token) => {
    token = String(token);
    if (token === "") throw new DOMException("The token must not be empty.", "SyntaxError");
    if (/\s/.test(token)) throw new DOMException("The token must not contain whitespace.", "InvalidCharacterError");
    return token;
  };
  class DOMTokenList {
    #element;
    #name;
    #known;
    constructor(element, name, known) {
      if (!making) throw new TypeError("Illegal constructor");
      this.#element = element;
      this.#name = name;
      this.#known = known;
    }
    #read() {
      const value = this.#element.getAttribute(this.#name);
      return value ? [...new Set(value.split(/\s+/).filter(Boolean))] : [];
    }
    #write(list) { this.#element.setAttribute(this.#name, list.join(" ")); }
    get length() { return this.#read().length; }
    get value() { return this.#element.getAttribute(this.#name) || ""; }
    set value(value) { this.#element.setAttribute(this.#name, String(value)); }
    item(index) { return this.#read()[index] ?? null; }
    contains(token) { return this.#read().includes(String(token)); }
    add(...tokens) {
      const list = this.#read();
      for (const token of tokens.map(check)) if (!list.includes(token)) list.push(token);
      this.#write(list);
    }
    remove(...tokens) {
      const gone = tokens.map(check);
      this.#write(this.#read().filter((token) => !gone.includes(token)));
    }
    toggle(token, force) {
      token = check(token);
      const list = this.#read();
      const at = list.indexOf(token);
      const wanted = force === undefined ? at < 0 : Boolean(force);
      if (wanted && at < 0) list.push(token);
      else if (!wanted && at >= 0) list.splice(at, 1);
      else return wanted;
      this.#write(list);
      return wanted;
    }
    replace(token, other) {
      token = check(token);
      other = check(other);
      const list = this.#read();
      const at = list.indexOf(token);
      if (at < 0) return false;
      list[at] = other;
      this.#write([...new Set(list)]);
      return true;
    }
    supports(token) {
      if (!this.#known) throw new TypeError("This list has no supported tokens.");
      return this.#known.includes(String(token).toLowerCase());
    }
    forEach(callback, thisArg) { this.#read().forEach((token, index) => callback.call(thisArg, token, index, this)); }
    keys() { return this.#read().keys(); }
    values() { return this.#read().values(); }
    entries() { return this.#read().entries(); }
    [Symbol.iterator]() { return this.#read().values(); }
    toString() { return this.value; }
  }
  const lists = new WeakMap(); // element -> { attribute name -> its list }
  const list = (name, known) => ({
    enumerable: true,
    configurable: true,
    get() {
      let mine = lists.get(this);
      if (!mine) lists.set(this, (mine = {}));
      if (!mine[name]) {
        making = true;
        try { mine[name] = new DOMTokenList(this, name, known); } finally { making = false; }
      }
      return mine[name];
    },
    set(value) { this.setAttribute(name, String(value)); },
  });

  return {
    DOMTokenList,
    element: { classList: list("class", null), relList: list("rel", ["stylesheet", "icon", "alternate"]) },
  };
})()
