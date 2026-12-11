// Custom elements can be registered and are never brought to life: no constructor runs and
// no `connectedCallback` is called. A page built from them shows what its markup alone shows.
// Compiled the first time a page names `customElements`.
(() => {
  "use strict";
  const defined = new Map();
  const waiting = new Map();
  const customElements = {
    define(name, constructor) {
      name = String(name);
      if (defined.has(name)) throw new DOMException("'" + name + "' has already been defined", "NotSupportedError");
      defined.set(name, constructor);
      for (const resolve of waiting.get(name) || []) resolve(constructor);
      waiting.delete(name);
    },
    get(name) { return defined.get(String(name)); },
    getName(constructor) { for (const [name, known] of defined) if (known === constructor) return name; return null; },
    whenDefined(name) {
      name = String(name);
      if (defined.has(name)) return Promise.resolve(defined.get(name));
      return new Promise((resolve) => { waiting.set(name, [...(waiting.get(name) || []), resolve]); });
    },
    upgrade() {},
  };
  return { customElements };
})()
