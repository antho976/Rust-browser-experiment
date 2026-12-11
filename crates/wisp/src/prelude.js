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

  // Large and seldom wanted: kept as text outside the page, and compiled when a page first
  // names one of them. A page that never does pays nothing for it.
  const text = __blitz_part;
  const made = {};
  const part = (name) => (made[name] ??= (0, eval)(text(name)));
  // A global of that kind is found by the object placed just above the window's own
  // prototype, which is asked only for a name nothing else has: no function is made for it
  // until then. (A missed lookup of a global costs 0.4 microseconds through it, against 0.1.)
  const lazy = Object.create(null);
  const onDemand = (name, globals, replace = false) => {
    for (const global of globals) {
      if (replace) delete globalThis[global];
      else if (global in globalThis) continue;
      lazy[global] = name;
    }
  };
  // One `EventTarget.prototype`, which the window and every node inherit, as in a browser:
  // the bindings gave each its own three functions, and a page that replaces
  // `addEventListener` where it belongs (YouTube's polyfill does) missed them all. A target a
  // script makes itself keeps its listeners in the "events" part.
  const eventTarget = {};
  {
    const node = Node.prototype;
    for (const name of ["addEventListener", "removeEventListener", "dispatchEvent"]) {
      const ofNode = node[name];
      const ofWindow = globalThis[name];
      delete node[name];
      delete globalThis[name];
      const shared = function (a, b, c) {
        if (this === undefined || this === null || this === globalThis) return ofWindow(a, b, c);
        return this.nodeType === undefined ? part("events")[name](this, a, b, c) : ofNode.call(this, a, b, c);
      };
      Object.defineProperty(shared, "name", { value: name });
      Object.defineProperty(eventTarget, name, { value: shared, writable: true, configurable: true });
    }
    const made = function EventTarget() {
      if (!new.target) throw new TypeError("Failed to construct 'EventTarget': use 'new'");
    };
    made.prototype = eventTarget;
    Object.defineProperty(eventTarget, "constructor", { value: made, writable: true, configurable: true });
    globalThis.EventTarget = made;
    Object.setPrototypeOf(eventTarget, Object.getPrototypeOf(node));
    Object.setPrototypeOf(node, eventTarget);
  }
  {
    const top = Object.getPrototypeOf(globalThis);
    Object.setPrototypeOf(top, new Proxy(Object.create(eventTarget), {
      has(target, key) { return key in lazy || key in target; },
      get(target, key, receiver) {
        const name = typeof key === "string" ? lazy[key] : undefined;
        if (name === undefined) return Reflect.get(target, key, receiver);
        const value = part(name)[key];
        Object.defineProperty(globalThis, key, { value, writable: true, configurable: true });
        return value;
      },
    }));
  }
  // The same for members of a prototype: `key` names the part's table of descriptors.
  const members = (object, name, key, list) => {
    for (const member of list.split(" ")) {
      if (member in object) continue;
      const descriptor = () => part(name)[key][member];
      Object.defineProperty(object, member, {
        configurable: true,
        get() { const real = descriptor(); return real.get ? real.get.call(this) : real.value; },
        set(value) {
          const real = descriptor();
          if (real.set) real.set.call(this, value);
          else Object.defineProperty(this, member, { value, writable: true, enumerable: true, configurable: true });
        },
      });
    }
  };
  // The bindings' `EventTarget` names an interface and can make nothing: this one replaces it.
  onDemand("events", ["AbortController", "AbortSignal"]);
  onDemand("xhr", ["XMLHttpRequest", "XMLHttpRequestEventTarget", "XMLHttpRequestUpload"]);
  onDemand("walker", ["TreeWalker", "NodeIterator"]);
  onDemand("page", ["localStorage", "sessionStorage", "matchMedia"]);
  onDemand("observers", ["IntersectionObserver", "IntersectionObserverEntry", "ResizeObserver", "ResizeObserverEntry", "PerformanceObserver"]);
  onDemand("reactions", ["customElements", "CustomElementRegistry", "MutationObserver"]);
  // `HTMLElement` is what a custom element's class extends: making one is the registry's
  // work. Its prototype is the one every element has.
  {
    const html = function HTMLElement() { return part("reactions").construct(new.target); };
    html.prototype = Element.prototype;
    globalThis.HTMLElement = html;
  }
  // The bindings stub a few of these themselves, as names nothing is an instance of.
  onDemand("interfaces", (
    "HTMLAnchorElement HTMLAreaElement HTMLAudioElement HTMLBodyElement HTMLBRElement " +
    "HTMLButtonElement HTMLCanvasElement HTMLDetailsElement HTMLDialogElement HTMLDivElement " +
    "HTMLFormElement HTMLHeadElement HTMLHeadingElement HTMLHtmlElement HTMLIFrameElement " +
    "HTMLImageElement HTMLInputElement HTMLLabelElement HTMLLIElement HTMLLinkElement " +
    "HTMLMediaElement HTMLMetaElement HTMLOListElement HTMLOptionElement HTMLParagraphElement " +
    "HTMLPreElement HTMLScriptElement HTMLSelectElement HTMLSlotElement HTMLSpanElement " +
    "HTMLStyleElement HTMLTableElement HTMLTemplateElement HTMLTextAreaElement " +
    "HTMLTitleElement HTMLUListElement HTMLVideoElement HTMLUnknownElement SVGSVGElement " +
    "NodeList HTMLCollection"
  ).split(" "), true);
  onDemand("interfaces", ("CDATASection ProcessingInstruction DocumentType Attr " +
    "CSSStyleDeclaration MediaQueryList Location History Navigator Screen Performance Storage").split(" "));
  onDemand("lists", ["DOMTokenList"]);
  onDemand("attributes", ["NamedNodeMap"]);
  members(Element.prototype, "lists", "element", "classList relList");
  {
    // The bindings' `attributes` is a plain array: the part gives it its methods.
    const plain = Object.getOwnPropertyDescriptor(Element.prototype, "attributes").get;
    Object.defineProperty(Element.prototype, "attributes", {
      configurable: true, enumerable: true,
      get() { return part("attributes").attributes(this, plain.call(this)); },
    });
  }
  onDemand("events", ("WheelEvent DragEvent CompositionEvent ProgressEvent MessageEvent PromiseRejectionEvent " +
    "ClipboardEvent StorageEvent ToggleEvent").split(" "));
  members(Document.prototype, "page", "document", "cookie");
  members(Document.prototype, "dom", "document", "implementation all");
  onDemand("dom", ["Audio", "__blitz_inert_document", "DOMParser", "XMLSerializer"]);
  onDemand("timing", ["PerformanceEntry", "PerformanceMark", "PerformanceMeasure"]);
  onDemand("crypto", ["crypto", "Crypto"]);
  onDemand("canvas", ["__blitz_canvas", "CanvasRenderingContext2D", "CanvasGradient", "CanvasPattern", "ImageData", "Path2D"]);
  // The engine's `Intl` is mended the first time a page names it (the "intl" part). A number
  // written for its locale without naming it goes the same way.
  Object.defineProperty(globalThis, "__blitz_intl", { value: Intl });
  onDemand("intl", ["Intl"], true);
  Number.prototype.toLocaleString = function toLocaleString(locales, options) {
    return new Intl.NumberFormat(locales, options).format(this.valueOf());
  };
  onDemand("shadow", ["ShadowRoot", "ElementInternals", "CustomStateSet"], true);
  members(Element.prototype, "shadow", "element", "attachShadow shadowRoot assignedSlot attachInternals");
  members(Document.prototype, "shadow", "document", "adoptedStyleSheets");
  globalThis.__blitz_constructed_sheet = (options) => part("shadow").sheet(options);
  onDemand("range", ["Range"]);
  members(Document.prototype, "range", "document", "createRange");
  members(Element.prototype, "dom", "element", "insertAdjacentHTML insertAdjacentElement insertAdjacentText");
  members(Node.prototype, "dom", "node", "compareDocumentPosition isSameNode isEqualNode normalize");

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

  // ---- Small things scripts read or call on their first line, each missing from the
  // bindings. `add` never replaces something the bindings gain later.
  const add = (object, members) => {
    for (const [name, descriptor] of Object.entries(Object.getOwnPropertyDescriptors(members))) {
      if (!(name in object)) Object.defineProperty(object, name, { ...descriptor, configurable: true });
    }
  };

  add(Element.prototype, {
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
      // The old way to ask when the page began. Every moment in it is that one.
      timing: new Proxy({}, { get: (target, key) => (typeof key === "string" && key !== "toJSON" ? Math.round(started) : undefined) }),
      navigation: { type: 0, redirectCount: 0 },
      now: () => __blitz_now(),
      // Marks and measures are kept by the "timing" part, compiled when first asked.
      mark: (...given) => part("timing").mark(...given), measure: (...given) => part("timing").measure(...given),
      clearMarks: (name) => part("timing").clearMarks(name), clearMeasures: (name) => part("timing").clearMeasures(name),
      getEntries: () => part("timing").getEntries(), getEntriesByType: (type) => part("timing").getEntriesByType(type),
      getEntriesByName: (name, type) => part("timing").getEntriesByName(name, type),
      clearResourceTimings() {}, setResourceTimingBufferSize() {},
      toJSON() { return { timeOrigin: started }; },
    },
    get origin() { return String(location.origin); },
    get isSecureContext() { return location.protocol === "https:"; },
    name: "",
    // The window has no dialogs yet: an alert says nothing, a question is answered "no".
    alert() {}, confirm() { return false; }, prompt() { return null; }, print() {},
    focus() {}, blur() {},
    reportError(error) { __blitz_report_error(error, "reportError"); },
    // A message to this window itself, there being no other yet. It arrives later, as one
    // to another window would: pages use it to put work off (schedulers, polyfills).
    postMessage(data) {
      setTimeout(() => dispatchEvent(new MessageEvent("message", { data, origin: location.origin, source: globalThis })), 0);
    },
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

  // ---- What follows was found by loading real sites (docs/perf/SITES-2026-12-11.md).

  // Small element members the bindings lack. (Attributes as properties, `script.src` and the
  // like, are native: vendor/blitz-vibey-script/src/dom/element/reflect.rs.)
  {
    // Only what every element has: what belongs to particular elements (`script.text`,
    // `img.complete`) is native too, on the prototype of that element.
    add(Element.prototype, {
      get isContentEditable() { return false; },
      get contentEditable() { return this.getAttribute("contenteditable") ?? "inherit"; },
      set contentEditable(value) { this.setAttribute("contenteditable", value); },
      hasAttributes() { return this.getAttributeNames().length > 0; },
      // Namespaced attributes are kept under their plain names.
      getAttributeNS(namespace, name) { return this.getAttribute(name); },
      setAttributeNS(namespace, name, value) { this.setAttribute(String(name).replace(/^.*:/, ""), value); },
      removeAttributeNS(namespace, name) { this.removeAttribute(name); },
      hasAttributeNS(namespace, name) { return this.hasAttribute(name); },
      getAttributeNode(name) {
        const value = this.getAttribute(name);
        return value === null ? null : { name, localName: name, value, specified: true, ownerElement: this, nodeType: 2 };
      },
    });
  }

  {
    const positions = {
      DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4,
      DOCUMENT_POSITION_CONTAINS: 8, DOCUMENT_POSITION_CONTAINED_BY: 16, DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC: 32,
    };
    add(Node, positions);
    add(Node.prototype, { ...positions, getRootNode() { let node = this; while (node.parentNode) node = node.parentNode; return node; } });
  }
  add(Document.prototype, {
    adoptNode(node) { node.parentNode?.removeChild(node); return node; },
  });

  // `new Image()` is an `<img>` that is not in the page yet.
  if (!("Image" in globalThis)) {
    globalThis.Image = function Image(width, height) {
      const image = document.createElement("img");
      if (width !== undefined) image.setAttribute("width", String(width));
      if (height !== undefined) image.setAttribute("height", String(height));
      return image;
    };
  }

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
