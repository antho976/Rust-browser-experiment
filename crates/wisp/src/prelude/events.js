// The listeners of an `EventTarget` a script made itself (the window's and a node's are the
// bindings' own; all three are reached through the one `EventTarget.prototype` in
// prelude.js), `AbortController`, how a script calls off a `fetch()` or drops a set of
// listeners, and the kinds of event the bindings do not make.
// Compiled the first time a page uses one of them.
(() => {
  "use strict";
  const lists = new WeakMap();
  const same = (entry, listener, capture) => entry.listener === listener && entry.capture === capture;
  const captures = (options) => (typeof options === "boolean" ? options : !!options?.capture);
  const removeEventListener = (target, type, listener, options) => {
    const list = lists.get(target)?.get(String(type));
    const at = list ? list.findIndex((entry) => same(entry, listener, captures(options))) : -1;
    if (at >= 0) list.splice(at, 1);
  };
  const addEventListener = (target, type, listener, options) => {
    if (!listener) return;
    type = String(type);
    const capture = captures(options);
    let all = lists.get(target);
    if (!all) lists.set(target, (all = new Map()));
    let list = all.get(type);
    if (!list) all.set(type, (list = []));
    if (list.some((entry) => same(entry, listener, capture))) return;
    list.push({ listener, capture, once: !!options?.once });
    options?.signal?.addEventListener?.("abort", () => removeEventListener(target, type, listener, capture), { once: true });
  };
  const dispatchEvent = (target, event) => {
    for (const name of ["target", "currentTarget", "srcElement"]) {
      Object.defineProperty(event, name, { value: target, configurable: true });
    }
    const heard = [...(lists.get(target)?.get(event.type) || [])];
    const handler = target["on" + event.type];
    if (typeof handler === "function") heard.unshift({ listener: handler });
    for (const entry of heard) {
      if (entry.once) removeEventListener(target, event.type, entry.listener, entry.capture);
      try {
        if (typeof entry.listener === "function") entry.listener.call(target, event);
        else entry.listener.handleEvent(event);
      } catch (error) {
        reportError(error);
      }
    }
    Object.defineProperty(event, "currentTarget", { value: null, configurable: true });
    return !event.defaultPrevented;
  };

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
  // The kinds of event the bindings do not make themselves: each copies the members of its
  // init dictionary onto the event, as theirs do.
  const kinds = {};
  const kind = (name, Parent, fields) => {
    kinds[name] = { [name]: class extends Parent {
      constructor(type, init) {
        super(type, init);
        for (const field in fields) this[field] = init?.[field] ?? fields[field];
      }
    } }[name];
  };
  kind("WheelEvent", MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
  kind("DragEvent", MouseEvent, { dataTransfer: null });
  kind("CompositionEvent", UIEvent, { data: "" });
  kind("ProgressEvent", Event, { lengthComputable: false, loaded: 0, total: 0 });
  kind("MessageEvent", Event, { data: null, origin: "", lastEventId: "", source: null, ports: [] });
  kind("PromiseRejectionEvent", Event, { promise: null, reason: undefined });
  kind("ClipboardEvent", Event, { clipboardData: null });
  kind("StorageEvent", Event, { key: null, oldValue: null, newValue: null, url: "", storageArea: null });
  kind("ToggleEvent", Event, { oldState: "", newState: "" });
  return { addEventListener, removeEventListener, dispatchEvent, AbortSignal, AbortController, ...kinds };
})()
