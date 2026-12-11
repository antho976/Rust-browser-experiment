// Shadow trees, as far as a script can tell: `attachShadow`, `shadowRoot`, `ShadowRoot`,
// slots (`assignedNodes`, `assignedSlot`), `attachInternals`, and style sheets a script makes
// (`new CSSStyleSheet()`, `adoptedStyleSheets`).
//
// Not there: a shadow tree is not drawn. An element with one still shows its own children,
// as it did before its component ran, so a component whose shadow tree is one <slot> looks
// right and one that draws everything there shows nothing of it. Events do not cross from a
// shadow tree to its host, `slotchange` is never sent, and a sheet a shadow root adopts
// styles nothing. A sheet the document adopts does apply, as a <style> at the end of <head>.
// Compiled the first time a page names one of them.
(() => {
  "use strict";
  const roots = new WeakMap(); // host -> its root, open or closed
  const facts = new WeakMap(); // root -> { host, mode, ... }
  const fact = (root) => {
    const known = facts.get(root);
    if (!known) throw new TypeError("Illegal invocation");
    return known;
  };
  const hosts = " article aside blockquote body div footer h1 h2 h3 h4 h5 h6 header main nav p section span ";
  const custom = (element) => element.localName.includes("-");

  // Sheets a script makes. Each keeps its rules as text.
  const sheets = new WeakMap(); // sheet -> { rules: [text], shown: <style> or null }
  const sheet = (object) => {
    const known = sheets.get(object);
    if (!known) throw new TypeError("Illegal invocation");
    return known;
  };
  // The rules of a sheet's text: cut where a top-level block or statement ends.
  const cut = (text) => {
    const rules = [];
    let depth = 0, from = 0;
    for (let at = 0; at < text.length; at++) {
      const char = text[at];
      if (char === "/" && text[at + 1] === "*") {
        const end = text.indexOf("*/", at + 2);
        at = end < 0 ? text.length : end + 1;
      } else if (char === '"' || char === "'") {
        for (at++; at < text.length && text[at] !== char; at++) if (text[at] === "\\") at++;
      } else if (char === "{") depth++;
      else if (char === "}" || (char === ";" && depth === 0)) {
        if (char === "}" && --depth > 0) continue;
        depth = Math.max(depth, 0);
        const rule = text.slice(from, at + 1).trim();
        if (rule && rule !== ";" && rule !== "}") rules.push(rule);
        from = at + 1;
      }
    }
    return rules;
  };
  const show = (known) => { if (known.shown) known.shown.textContent = known.rules.join("\n"); };
  const ruleOf = (parent, text) => ({
    cssText: text, type: text.startsWith("@") ? 0 : 1, parentStyleSheet: parent, parentRule: null,
    selectorText: text.startsWith("@") ? undefined : text.slice(0, Math.max(text.indexOf("{"), 0)).trim(),
  });
  const made = Object.create(CSSStyleSheet.prototype, Object.getOwnPropertyDescriptors({
    get ownerNode() { sheet(this); return null; },
    get href() { return null; },
    get title() { return null; },
    get media() { return { mediaText: "", length: 0, item: () => null, toString: () => "" }; },
    get disabled() { return sheet(this).disabled === true; },
    set disabled(value) { sheet(this).disabled = Boolean(value); },
    get cssRules() {
      const list = sheet(this).rules.map((text) => ruleOf(this, text));
      list.item = (index) => list[index] ?? null;
      return list;
    },
    get rules() { return this.cssRules; },
    insertRule(rule, index = 0) {
      const known = sheet(this);
      index = Number(index) >>> 0;
      if (index > known.rules.length) throw new DOMException("The index is past the end of the sheet's rules.", "IndexSizeError");
      const [one, ...more] = cut(String(rule).trim().endsWith("}") ? String(rule) : String(rule) + ";");
      if (one === undefined || more.length) throw new DOMException("That is not one rule.", "SyntaxError");
      known.rules.splice(index, 0, one);
      show(known);
      return index;
    },
    deleteRule(index) {
      const known = sheet(this);
      index = Number(index) >>> 0;
      if (index >= known.rules.length) throw new DOMException("The sheet has no rule there.", "IndexSizeError");
      known.rules.splice(index, 1);
      show(known);
    },
    replaceSync(text) {
      const known = sheet(this);
      known.rules = cut(String(text));
      show(known);
    },
    replace(text) {
      try { this.replaceSync(text); } catch (error) { return Promise.reject(error); }
      return Promise.resolve(this);
    },
  }));
  const makeSheet = (options) => {
    const object = Object.create(made);
    sheets.set(object, { rules: [], shown: null, disabled: Boolean(options && options.disabled) });
    return object;
  };
  // What adopts sheets keeps them in an array a page may assign or change in place
  // (`adoptedStyleSheets.push(sheet)`); `settle` is told of either.
  const adopting = (settle) => {
    let list = [];
    const watched = () => new Proxy(list, {
      set(target, key, value) { target[key] = value; settle(target); return true; },
      deleteProperty(target, key) { delete target[key]; settle(target); return true; },
    });
    let seen = watched();
    return {
      get() { return seen; },
      set(value) {
        const next = [...value];
        for (const one of next) if (!sheets.has(one)) throw new DOMException("Only a sheet made with new CSSStyleSheet() can be adopted.", "NotAllowedError");
        list = next;
        seen = watched();
        settle(list);
      },
    };
  };
  let ofDocument = null;
  const documentAdopts = () => ofDocument ??= adopting((list) => {
    const wanted = new Set(list.filter((one) => sheets.has(one)));
    for (const old of document.querySelectorAll("style[data-adopted]")) old.remove();
    for (const one of wanted) {
      const known = sheets.get(one);
      known.shown ??= Object.assign(document.createElement("style"), { textContent: known.rules.join("\n") });
      known.shown.setAttribute("data-adopted", "");
      if (!known.disabled) (document.head || document.documentElement).appendChild(known.shown);
    }
  });

  function ShadowRoot() { throw new TypeError("Illegal constructor"); }
  ShadowRoot.prototype = Object.create(DocumentFragment.prototype, Object.getOwnPropertyDescriptors({
    constructor: ShadowRoot,
    get host() { return fact(this).host; },
    get mode() { return fact(this).mode; },
    get delegatesFocus() { return fact(this).delegatesFocus; },
    get slotAssignment() { return fact(this).slotAssignment; },
    get clonable() { return fact(this).clonable; },
    get serializable() { return fact(this).serializable; },
    get innerHTML() { return [...this.childNodes].map((node) => node.outerHTML ?? (node.nodeType === 8 ? "<!--" + node.data + "-->" : node.textContent)).join(""); },
    set innerHTML(html) {
      const template = document.createElement("template");
      template.innerHTML = html;
      this.replaceChildren(...template.content.childNodes);
    },
    setHTMLUnsafe(html) { this.innerHTML = html; },
    getHTML() { return this.innerHTML; },
    get adoptedStyleSheets() { return (fact(this).adopts ??= adopting(() => {})).get(); },
    set adoptedStyleSheets(list) { (fact(this).adopts ??= adopting(() => {})).set(list); },
    get styleSheets() { return []; },
    get activeElement() { return null; },
    get fullscreenElement() { return null; },
    get pointerLockElement() { return null; },
    getElementById(id) {
      for (const element of this.querySelectorAll("[id]")) if (element.id === String(id)) return element;
      return null;
    },
    elementFromPoint() { return null; },
    elementsFromPoint() { return []; },
    getAnimations() { return []; },
    getSelection() { return null; },
    get [Symbol.toStringTag]() { return "ShadowRoot"; },
  }));
  Object.defineProperty(ShadowRoot, Symbol.hasInstance, { configurable: true, value: (value) => facts.has(value) });

  // The slot of a shadow tree that a child of its host goes to: the first of that name.
  const slotFor = (root, name) => {
    for (const slot of root.querySelectorAll("slot")) if ((slot.getAttribute("name") || "") === name) return slot;
    return null;
  };
  const slotName = (node) => (node.nodeType === 1 ? node.getAttribute("slot") || "" : "");
  const assigned = (slot, flatten) => {
    const root = slot.getRootNode();
    if (!facts.has(root)) return [];
    const name = slot.getAttribute("name") || "";
    if (slotFor(root, name) !== slot) return [];
    const nodes = [...fact(root).host.childNodes].filter((node) => (node.nodeType === 1 || node.nodeType === 3) && slotName(node) === name);
    return nodes.length || !flatten ? nodes : [...slot.childNodes];
  };
  const slotProto = __blitz_tag_proto("slot");
  if (slotProto && !("assignedNodes" in slotProto)) {
    Object.defineProperties(slotProto, Object.getOwnPropertyDescriptors({
      assignedNodes(options) { return assigned(this, Boolean(options && options.flatten)); },
      assignedElements(options) { return assigned(this, Boolean(options && options.flatten)).filter((node) => node.nodeType === 1); },
      assign() {},
    }));
  }

  class CustomStateSet extends Set {}
  let making = false;
  const internals = new WeakSet();
  class ElementInternals {
    #element;
    #validity = { message: "", flags: {} };
    constructor(element) {
      if (!making) throw new TypeError("Illegal constructor");
      this.#element = element;
      this.states = new CustomStateSet();
    }
    get shadowRoot() { return roots.get(this.#element) ?? null; }
    get form() { return this.#element.closest("form"); }
    get labels() { return []; }
    get willValidate() { return false; }
    get validity() { return { valid: !Object.values(this.#validity.flags).some(Boolean), ...this.#validity.flags }; }
    get validationMessage() { return this.#validity.message; }
    setFormValue() {}
    setValidity(flags = {}, message = "") { this.#validity = { flags: { ...flags }, message: String(message) }; }
    checkValidity() { return this.validity.valid; }
    reportValidity() { return this.validity.valid; }
  }

  const element = Object.getOwnPropertyDescriptors({
    attachShadow(init) {
      if (init === null || typeof init !== "object" || (init.mode !== "open" && init.mode !== "closed")) {
        throw new TypeError("attachShadow takes { mode: \"open\" } or { mode: \"closed\" }.");
      }
      if (!custom(this) && !hosts.includes(" " + this.localName + " ")) {
        throw new DOMException("A <" + this.localName + "> cannot have a shadow tree.", "NotSupportedError");
      }
      if (roots.has(this)) throw new DOMException("This element has a shadow tree already.", "NotSupportedError");
      const root = document.createDocumentFragment();
      Object.setPrototypeOf(root, ShadowRoot.prototype);
      facts.set(root, {
        host: this, mode: init.mode, delegatesFocus: Boolean(init.delegatesFocus),
        slotAssignment: init.slotAssignment === "manual" ? "manual" : "named",
        clonable: Boolean(init.clonable), serializable: Boolean(init.serializable), adopts: null,
      });
      roots.set(this, root);
      return root;
    },
    get shadowRoot() {
      const root = roots.get(this);
      return root && fact(root).mode === "open" ? root : null;
    },
    get assignedSlot() {
      const root = this.parentNode && roots.get(this.parentNode);
      return root && fact(root).mode === "open" ? slotFor(root, slotName(this)) : null;
    },
    attachInternals() {
      if (!custom(this)) throw new DOMException("Only a custom element has internals.", "NotSupportedError");
      if (internals.has(this)) throw new DOMException("This element's internals were taken already.", "NotSupportedError");
      internals.add(this);
      making = true;
      try { return new ElementInternals(this); } finally { making = false; }
    },
  });
  const ofDocumentMembers = Object.getOwnPropertyDescriptors({
    get adoptedStyleSheets() { return documentAdopts().get(); },
    set adoptedStyleSheets(list) { documentAdopts().set(list); },
  });
  return { ShadowRoot, ElementInternals, CustomStateSet, element, document: ofDocumentMembers, sheet: makeSheet };
})()
