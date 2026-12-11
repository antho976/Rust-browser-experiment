// `EventTarget` that a script can make and extend (the bindings' own names an interface and
// nothing more; a node or the window is still an instance of this one), and
// `AbortController`, how a script calls off a `fetch()` or drops a set of listeners.
// Compiled the first time a page names one of them.
(() => {
  "use strict";
  const lists = new WeakMap();
  const same = (entry, listener, capture) => entry.listener === listener && entry.capture === capture;
  const captures = (options) => (typeof options === "boolean" ? options : !!options?.capture);
  class EventTarget {
    addEventListener(type, listener, options) {
      if (!listener) return;
      type = String(type);
      const capture = captures(options);
      let all = lists.get(this);
      if (!all) lists.set(this, (all = new Map()));
      let list = all.get(type);
      if (!list) all.set(type, (list = []));
      if (list.some((entry) => same(entry, listener, capture))) return;
      list.push({ listener, capture, once: !!options?.once });
      options?.signal?.addEventListener?.("abort", () => this.removeEventListener(type, listener, capture), { once: true });
    }
    removeEventListener(type, listener, options) {
      const list = lists.get(this)?.get(String(type));
      const at = list ? list.findIndex((entry) => same(entry, listener, captures(options))) : -1;
      if (at >= 0) list.splice(at, 1);
    }
    dispatchEvent(event) {
      for (const name of ["target", "currentTarget", "srcElement"]) {
        Object.defineProperty(event, name, { value: this, configurable: true });
      }
      const heard = [...(lists.get(this)?.get(event.type) || [])];
      const handler = this["on" + event.type];
      if (typeof handler === "function") heard.unshift({ listener: handler });
      for (const entry of heard) {
        if (entry.once) this.removeEventListener(event.type, entry.listener, entry.capture);
        try {
          if (typeof entry.listener === "function") entry.listener.call(this, event);
          else entry.listener.handleEvent(event);
        } catch (error) {
          reportError(error);
        }
      }
      Object.defineProperty(event, "currentTarget", { value: null, configurable: true });
      return !event.defaultPrevented;
    }
    static [Symbol.hasInstance](value) {
      if (Function.prototype[Symbol.hasInstance].call(this, value)) return true;
      return this === EventTarget && (value === globalThis || (typeof Node === "function" && value instanceof Node));
    }
  }

  const states = new WeakMap();
  let making = false;
  const abort = (signal, reason) => {
    const state = states.get(signal);
    if (state.aborted) return;
    state.aborted = true;
    state.reason = reason === undefined ? new DOMException("signal is aborted without reason", "AbortError") : reason;
    signal.dispatchEvent(new Event("abort"));
  };
  class AbortSignal extends EventTarget {
    constructor() {
      if (!making) throw new TypeError("Illegal constructor");
      super();
      states.set(this, { aborted: false, reason: undefined });
      this.onabort = null;
    }
    get aborted() { return states.get(this).aborted; }
    get reason() { return states.get(this).reason; }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    static abort(reason) { const signal = make(); abort(signal, reason); return signal; }
    static timeout(ms) {
      const signal = make();
      setTimeout(() => abort(signal, new DOMException("signal timed out", "TimeoutError")), ms);
      return signal;
    }
    static any(signals) {
      const signal = make();
      for (const other of signals) {
        if (other.aborted) { abort(signal, other.reason); break; }
        other.addEventListener("abort", () => abort(signal, other.reason), { once: true });
      }
      return signal;
    }
  }
  const make = () => { making = true; try { return new AbortSignal(); } finally { making = false; } };
  class AbortController {
    constructor() { Object.defineProperty(this, "signal", { value: make(), enumerable: true }); }
    abort(reason) { abort(this.signal, reason); }
  }
  return { EventTarget, AbortSignal, AbortController };
})()
