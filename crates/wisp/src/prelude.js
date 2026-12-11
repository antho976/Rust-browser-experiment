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
        setTimeout(() => dispatchEvent(new HashChangeEvent("hashchange", { oldURL, newURL })), 0);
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

  // `document.cookie` did not exist, and a script that reads it (most of the web's first
  // inline script does) died on `undefined.match`. This is a jar the page's scripts can read
  // and write for as long as the page lives. It is not the network's jar: what is set here is
  // not sent to the server, and what the server set is not seen here.
  if (!("cookie" in Document.prototype)) {
    const jar = new Map();
    Object.defineProperty(Document.prototype, "cookie", {
      configurable: true,
      enumerable: true,
      get() {
        const now = Date.now();
        const live = [];
        for (const [name, cookie] of jar) {
          if (cookie.expires !== null && cookie.expires <= now) jar.delete(name);
          else live.push(name === "" ? cookie.value : name + "=" + cookie.value);
        }
        return live.join("; ");
      },
      set(text) {
        const [pair, ...attributes] = String(text).split(";");
        const eq = pair.indexOf("=");
        const name = (eq < 0 ? "" : pair.slice(0, eq)).trim();
        const value = (eq < 0 ? pair : pair.slice(eq + 1)).trim();
        let expires = null;
        for (const attribute of attributes) {
          const [key, ...rest] = attribute.split("=");
          const setting = rest.join("=").trim();
          if (key.trim().toLowerCase() === "max-age" && setting !== "" && !Number.isNaN(Number(setting))) {
            expires = Date.now() + Number(setting) * 1000;
          } else if (key.trim().toLowerCase() === "expires" && expires === null) {
            const at = Date.parse(setting);
            if (!Number.isNaN(at)) expires = at;
          }
        }
        if (expires !== null && expires <= Date.now()) jar.delete(name);
        else jar.set(name, { value, expires });
      },
    });
  }

  // `localStorage` and `sessionStorage` did not exist. These keep what a page stores for as
  // long as the page lives, which is what a private window does; nothing reaches the disk yet.
  const storage = () => {
    const items = new Map();
    const methods = {
      getItem(key) { key = String(key); return items.has(key) ? items.get(key) : null; },
      setItem(key, value) { items.set(String(key), String(value)); },
      removeItem(key) { items.delete(String(key)); },
      clear() { items.clear(); },
      key(index) { return [...items.keys()][index] ?? null; },
    };
    // `localStorage.name` and `localStorage.name = value` are items too.
    return new Proxy(methods, {
      get(target, key) {
        if (key === "length") return items.size;
        if (typeof key !== "string" || key in target) return target[key];
        return items.has(key) ? items.get(key) : undefined;
      },
      set(target, key, value) {
        if (typeof key === "string" && !(key in target)) items.set(key, String(value));
        return true;
      },
      has(target, key) { return key in target || key === "length" || items.has(key); },
      deleteProperty(target, key) { items.delete(key); return true; },
      ownKeys() { return [...items.keys()]; },
      getOwnPropertyDescriptor(target, key) {
        return items.has(key) ? { value: items.get(key), writable: true, enumerable: true, configurable: true } : undefined;
      },
    });
  };
  for (const name of ["localStorage", "sessionStorage"]) {
    if (!(name in globalThis)) globalThis[name] = storage();
  }

  // Every element here has one prototype, so `x instanceof HTMLLinkElement` cannot be answered
  // truthfully; but a script that only names the interface must not die on a ReferenceError.
  // These answer false, like the ones the bindings already stub.
  for (const name of [
    "HTMLAnchorElement", "HTMLAreaElement", "HTMLAudioElement", "HTMLBodyElement", "HTMLBRElement",
    "HTMLCanvasElement", "HTMLDetailsElement", "HTMLDialogElement", "HTMLDivElement",
    "HTMLFormElement", "HTMLHeadElement", "HTMLHeadingElement", "HTMLHtmlElement", "HTMLLabelElement",
    "HTMLLIElement", "HTMLLinkElement", "HTMLMediaElement", "HTMLMetaElement", "HTMLOListElement",
    "HTMLOptionElement", "HTMLParagraphElement", "HTMLPreElement", "HTMLScriptElement",
    "HTMLSlotElement", "HTMLSpanElement", "HTMLStyleElement", "HTMLTableElement",
    "HTMLTemplateElement", "HTMLTitleElement", "HTMLUListElement", "HTMLUnknownElement",
    "HTMLVideoElement", "SVGSVGElement", "ShadowRoot", "NodeList", "HTMLCollection",
  ]) {
    if (!(name in globalThis)) {
      const stub = function () { throw new TypeError("Illegal constructor"); };
      Object.defineProperty(stub, "name", { value: name });
      stub.prototype = {};
      globalThis[name] = stub;
    }
  }

  // ---- Small things scripts read or call on their first line, each missing from the
  // bindings. `add` never replaces something the bindings gain later.
  const add = (object, members) => {
    for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(members))) {
      if (!(name in object)) Object.defineProperty(object, name, { ...descriptor, configurable: true });
    }
  };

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
  add(Element.prototype, {
    insertAdjacentHTML(position, html) {
      // Parsed as the children of the element the new nodes will sit in.
      const inside = /^(afterbegin|beforeend)$/i.test(String(position)) ? this : this.parentNode;
      const holder = document.createElement(inside && inside.tagName ? inside.tagName : "div");
      holder.innerHTML = String(html);
      place(this, position, [...holder.childNodes]);
    },
    insertAdjacentElement(position, element) { place(this, position, [element]); return element; },
    insertAdjacentText(position, text) { place(this, position, [document.createTextNode(String(text))]); },
    toggleAttribute(name, force) {
      const has = this.hasAttribute(name);
      const want = force === undefined ? !has : Boolean(force);
      if (want && !has) this.setAttribute(name, "");
      if (!want && has) this.removeAttribute(name);
      return want;
    },
    // Listeners hear it; what a real click would then do (follow the link, tick the box) does
    // not happen yet.
    click() { this.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true })); },
    getRootNode() { let node = this; while (node.parentNode) node = node.parentNode; return node; },
  });

  add(Document.prototype, {
    get URL() { return String(location.href); },
    get documentURI() { return String(location.href); },
    get baseURI() { return String(location.href); },
    get location() { return globalThis.location; },
    get domain() { return String(location.hostname || ""); },
    get referrer() { return ""; },
    get characterSet() { return "UTF-8"; },
    get charset() { return "UTF-8"; },
    get inputEncoding() { return "UTF-8"; },
    get compatMode() { return "CSS1Compat"; },
    get contentType() { return "text/html"; },
    get hidden() { return false; },
    get visibilityState() { return "visible"; },
    get scripts() { return this.querySelectorAll("script"); },
    get forms() { return this.querySelectorAll("form"); },
    get images() { return this.querySelectorAll("img"); },
    get links() { return this.querySelectorAll("a[href], area[href]"); },
    hasFocus() { return true; },
    getElementsByName(name) { return this.querySelectorAll('[name="' + CSS.escape(String(name)) + '"]'); },
  });

  const origin = __blitz_now();
  const started = Date.now() - origin;
  add(globalThis, {
    performance: {
      timeOrigin: started,
      now: () => __blitz_now(),
      mark() {}, measure() {}, clearMarks() {}, clearMeasures() {},
      getEntries: () => [], getEntriesByType: () => [], getEntriesByName: () => [],
      toJSON() { return { timeOrigin: started }; },
    },
    get origin() { return String(location.origin); },
    get isSecureContext() { return location.protocol === "https:"; },
    name: "",
    // The window has no dialogs yet: an alert says nothing, a question is answered "no".
    alert() {}, confirm() { return false; }, prompt() { return null; }, print() {},
    focus() {}, blur() {},
    reportError(error) { setTimeout(() => { throw error; }, 0); },
    requestIdleCallback(callback) {
      const began = __blitz_now();
      return setTimeout(() => callback({ didTimeout: false, timeRemaining: () => Math.max(0, 50 - (__blitz_now() - began)) }), 1);
    },
    cancelIdleCallback(id) { clearTimeout(id); },
  });
  add(globalThis, {
    // The size of the window, there being no way yet to ask for the screen's.
    screen: {
      get width() { return innerWidth; }, get height() { return innerHeight; },
      get availWidth() { return innerWidth; }, get availHeight() { return innerHeight; },
      colorDepth: 24, pixelDepth: 24, orientation: { type: "landscape-primary", angle: 0 },
    },
  });
  add(navigator, {
    language: "en-US", languages: Object.freeze(["en-US"]), platform: "Linux x86_64", vendor: "",
    product: "Gecko", appName: "Netscape", appVersion: "5.0", onLine: true, cookieEnabled: true,
    hardwareConcurrency: 1, maxTouchPoints: 0, doNotTrack: null, webdriver: false,
    // Nothing is sent: a beacon exists to report on the person reading.
    sendBeacon() { return false; },
  });

  // `matchMedia`, for the questions scripts ask in practice: sizes of the window and what the
  // person prefers. A feature it does not know does not match.
  if (!("matchMedia" in globalThis)) {
    const px = (text) => {
      const [, number, unit] = /^(-?[\d.]+)(px|em|rem)?$/.exec(text.trim()) || [];
      return number === undefined ? NaN : Number(number) * (unit === "em" || unit === "rem" ? 16 : 1);
    };
    const feature = (text) => {
      const [name, value = ""] = text.split(":").map((part) => part.trim().toLowerCase());
      switch (name) {
        case "min-width": return innerWidth >= px(value);
        case "max-width": return innerWidth <= px(value);
        case "min-height": return innerHeight >= px(value);
        case "max-height": return innerHeight <= px(value);
        case "orientation": return value === (innerWidth >= innerHeight ? "landscape" : "portrait");
        case "prefers-color-scheme": return value === "light";
        case "prefers-reduced-motion": return value === "no-preference";
        case "prefers-contrast": return value === "no-preference";
        case "hover": case "any-hover": return value === "" || value === "hover";
        case "pointer": case "any-pointer": return value === "" || value === "fine";
        case "display-mode": return value === "browser";
        default: return false;
      }
    };
    const one = (query) => {
      let text = query.trim().toLowerCase();
      const negated = text.startsWith("not ");
      if (negated) text = text.slice(4);
      const matches = text.replace(/^only /, "").split(/\s+and\s+/).every((part) => {
        part = part.trim();
        if (part === "" || part === "all" || part === "screen") return true;
        if (part === "print" || part === "speech") return false;
        return part.startsWith("(") && part.endsWith(")") ? feature(part.slice(1, -1)) : false;
      });
      return negated ? !matches : matches;
    };
    const lists = new Set();
    globalThis.matchMedia = (query) => {
      const media = String(query);
      const listeners = new Set();
      let onchange = null;
      const list = {
        media,
        get matches() { return media.split(",").some(one); },
        get onchange() { return onchange; },
        set onchange(handler) { onchange = handler; lists.add(list); },
        addEventListener(type, listener) { if (type === "change" && listener) { listeners.add(listener); lists.add(list); } },
        removeEventListener(type, listener) { listeners.delete(listener); },
        addListener(listener) { this.addEventListener("change", listener); },
        removeListener(listener) { listeners.delete(listener); },
        dispatchEvent() { return true; },
      };
      list.was = list.matches;
      list.tell = () => {
        const now = list.matches;
        if (now === list.was) return;
        list.was = now;
        const event = { type: "change", media, matches: now, target: list, currentTarget: list };
        for (const listener of [...listeners, ...(typeof onchange === "function" ? [onchange] : [])]) {
          try { typeof listener === "function" ? listener.call(list, event) : listener.handleEvent(event); }
          catch (error) { reportError(error); }
        }
      };
      return list;
    };
    addEventListener("resize", () => { for (const list of lists) list.tell(); });
  }

  // Custom elements can be registered and are never brought to life: no constructor runs and
  // no `connectedCallback` is called. A page built from them shows what its markup alone shows.
  if (!("customElements" in globalThis)) {
    const defined = new Map();
    const waiting = new Map();
    globalThis.customElements = {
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
  }

  // The observers. None of them watches anything yet. So that a page waiting to be told its
  // content is on screen does not wait forever, IntersectionObserver reports each element as
  // fully visible once, and ResizeObserver reports each element's size once. MutationObserver
  // never reports: a script that relies on it will not see the page change.
  const later = (run) => setTimeout(run, 0);
  add(globalThis, {
    MutationObserver: class MutationObserver {
      constructor(callback) { if (typeof callback !== "function") throw new TypeError("MutationObserver needs a function"); }
      observe() {} disconnect() {} takeRecords() { return []; }
    },
    IntersectionObserver: class IntersectionObserver {
      #callback; #live = true;
      constructor(callback, options) { this.#callback = callback; this.root = options?.root ?? null; this.rootMargin = "0px"; this.thresholds = [0]; }
      observe(target) {
        later(() => {
          if (!this.#live) return;
          const rect = target.getBoundingClientRect();
          this.#callback([{ target, isIntersecting: true, intersectionRatio: 1, time: __blitz_now(),
            boundingClientRect: rect, intersectionRect: rect, rootBounds: null }], this);
        });
      }
      unobserve() {} disconnect() { this.#live = false; } takeRecords() { return []; }
    },
    ResizeObserver: class ResizeObserver {
      #callback; #live = true;
      constructor(callback) { this.#callback = callback; }
      observe(target) {
        later(() => {
          if (!this.#live) return;
          const rect = target.getBoundingClientRect();
          const size = [{ inlineSize: rect.width, blockSize: rect.height }];
          this.#callback([{ target, contentRect: rect, borderBoxSize: size, contentBoxSize: size, devicePixelContentBoxSize: size }], this);
        });
      }
      unobserve() {} disconnect() { this.#live = false; }
    },
    PerformanceObserver: class PerformanceObserver {
      static supportedEntryTypes = [];
      observe() {} disconnect() {} takeRecords() { return []; }
    },
  });

  // ---- What follows was found by loading real sites (docs/perf/SITES-2026-12-11.md).

  // `new Image()` is an `<img>` that is not in the page yet.
  if (!("Image" in globalThis)) {
    globalThis.Image = function Image(width, height) {
      const image = document.createElement("img");
      if (width !== undefined) image.setAttribute("width", String(width));
      if (height !== undefined) image.setAttribute("height", String(height));
      return image;
    };
  }

  // Large and seldom wanted: kept as text, and compiled when a page first names one of them.
  // A page that never does pays for a string.
  const parts = globalThis.__wisp_parts || {};
  delete globalThis.__wisp_parts;
  const made = {};
  const part = (name) => (made[name] ??= (0, eval)(parts[name]));
  // Each stays an accessor for good. Turning it into a plain property once the part is made
  // would be the natural thing, and the engine gets that wrong: code that has already read
  // the accessor once goes on calling what is now the value as if it were the getter.
  const onDemand = (name, globals, replace = false) => {
    for (const global of globals) {
      if (global in globalThis && !replace) continue;
      let own = false;
      let value;
      Object.defineProperty(globalThis, global, {
        configurable: true,
        get() { return own ? value : part(name)[global]; },
        set(next) { own = true; value = next; },
      });
    }
  };
  // The bindings' `EventTarget` names an interface and can make nothing: this one replaces it.
  onDemand("events", ["EventTarget"], true);
  onDemand("events", ["AbortController", "AbortSignal"]);
  onDemand("xhr", ["XMLHttpRequest", "XMLHttpRequestEventTarget", "XMLHttpRequestUpload"]);
  onDemand("walker", ["TreeWalker", "NodeIterator"]);
  if (!("NodeFilter" in globalThis)) {
    globalThis.NodeFilter = {
      FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3,
      SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 0x1, SHOW_ATTRIBUTE: 0x2, SHOW_TEXT: 0x4, SHOW_CDATA_SECTION: 0x8,
      SHOW_PROCESSING_INSTRUCTION: 0x40, SHOW_COMMENT: 0x80, SHOW_DOCUMENT: 0x100, SHOW_DOCUMENT_TYPE: 0x200,
      SHOW_DOCUMENT_FRAGMENT: 0x400,
    };
  }
  add(Document.prototype, {
    createTreeWalker(root, whatToShow, filter) { return new (part("walker").TreeWalker)(root, whatToShow, filter); },
    createNodeIterator(root, whatToShow, filter) { return new (part("walker").NodeIterator)(root, whatToShow, filter); },
  });
})();
