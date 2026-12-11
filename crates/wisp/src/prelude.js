// Run in every scripted page before its own scripts: parts of the web platform that the
// borrowed bindings lack and that are short to write on top of what they have. Each entry is a
// gap in the bindings, not a design; one that grows large belongs in Rust.
(() => {
  "use strict";

  // document.title could be read but not set.
  const title = Object.getOwnPropertyDescriptor(Document.prototype, "title");
  if (title && !title.set) {
    Object.defineProperty(Document.prototype, "title", {
      configurable: true,
      enumerable: true,
      get: title.get,
      set(value) {
        let element = this.querySelector("title");
        if (!element) {
          element = this.createElement("title");
          (this.head || this.documentElement).appendChild(element);
        }
        element.textContent = String(value);
      },
    });
  }

  // Scripts cannot create or dispatch events here (`new Event` is refused, there is no
  // `dispatchEvent`), and the engine never fires `hashchange`. So the listeners for the events
  // only this file fires are kept here and called directly.
  const ours = new Map([["hashchange", new Set()]]);
  const add = globalThis.addEventListener;
  const remove = globalThis.removeEventListener;
  globalThis.addEventListener = function (type, listener, options) {
    if (ours.has(type)) {
      if (listener) ours.get(type).add(listener);
      return;
    }
    return add.call(this, type, listener, options);
  };
  globalThis.removeEventListener = function (type, listener, options) {
    if (ours.has(type)) {
      ours.get(type).delete(listener);
      return;
    }
    return remove.call(this, type, listener, options);
  };
  const fire = (type, details) => {
    const event = Object.assign({
      type, target: globalThis, currentTarget: globalThis, bubbles: false, cancelable: false,
      defaultPrevented: false, isTrusted: true, timeStamp: Date.now(),
      preventDefault() {}, stopPropagation() {}, stopImmediatePropagation() {},
    }, details);
    const handler = globalThis["on" + type];
    for (const listener of [...ours.get(type), ...(typeof handler === "function" ? [handler] : [])]) {
      // One listener failing must not stop the others, as with real events.
      try {
        if (typeof listener === "function") listener.call(globalThis, event);
        else listener.handleEvent(event);
      } catch (error) {
        setTimeout(() => { throw error; }, 0);
      }
    }
  };

  // `location.hash = ...` changed a plain property and told nobody. It now updates
  // `location.href` and fires `hashchange`, which is how small routers work. `history.pushState`
  // changes the address without that event, so it is let through quietly.
  const where = globalThis.location;
  const plain = where && Object.getOwnPropertyDescriptor(where, "hash");
  if (plain && "value" in plain) {
    let hash = String(plain.value || "");
    let quiet = false;
    Object.defineProperty(where, "hash", {
      configurable: true,
      enumerable: true,
      get() { return hash; },
      set(value) {
        let next = String(value);
        if (next && !next.startsWith("#")) next = "#" + next;
        if (next === "#") next = "";
        if (next === hash) return;
        const oldURL = String(where.href);
        hash = next;
        if (quiet) return;
        where.href = oldURL.split("#")[0] + next;
        const newURL = String(where.href);
        setTimeout(() => fire("hashchange", { oldURL, newURL }), 0);
      },
    });
    for (const name of ["pushState", "replaceState"]) {
      const original = globalThis.history && globalThis.history[name];
      if (typeof original !== "function") continue;
      globalThis.history[name] = function (...args) {
        quiet = true;
        try { return original.apply(this, args); } finally { quiet = false; }
      };
    }
  }
})();
