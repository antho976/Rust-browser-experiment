// IntersectionObserver and ResizeObserver: what is on screen, and what size a thing is.
//
// Both are told when an element starts being watched, and after that only when something
// could have changed the answer: the window scrolled or changed size, the page finished
// loading, or the page's tree changed (one look, at most ten a second). A page at rest is
// not looked at, and costs nothing.
//
// Not there: an element is weighed against the window (or the `root` given) only, not
// against a scrolling box around it, and a change that neither scrolls nor touches the tree
// (an image arriving, an animation) is seen at the next change that does.
// PerformanceObserver takes what it is given and reports nothing.
// (`MutationObserver` is real: prelude/reactions.js.)
// Compiled the first time a page names one of them.
(() => {
  "use strict";
  const watching = new Set(); // every observer with something to watch
  let pending = 0, changes = null;
  const look = () => {
    pending = 0;
    for (const observer of [...watching]) observer[check]();
  };
  const soon = (wait) => { if (!pending) pending = setTimeout(look, wait); };
  const check = Symbol("check");
  const onScroll = () => soon(16);
  const started = (observer) => {
    if (!watching.size) {
      addEventListener("scroll", onScroll, true);
      addEventListener("resize", onScroll);
      addEventListener("load", onScroll);
      changes = new MutationObserver(() => soon(100));
      changes.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
    }
    watching.add(observer);
  };
  const stopped = (observer) => {
    watching.delete(observer);
    if (watching.size) return;
    removeEventListener("scroll", onScroll, true);
    removeEventListener("resize", onScroll);
    removeEventListener("load", onScroll);
    changes.disconnect();
    changes = null;
  };
  // Whether an element with nothing to its box is drawn at all.
  const drawn = (element) => {
    if (!element.isConnected) return false;
    for (let at = element; at && at.nodeType === 1; at = at.parentNode) {
      if (getComputedStyle(at).display === "none") return false;
    }
    return true;
  };
  const box = (left, top, right, bottom) => ({
    x: left, y: top, left, top, right, bottom, width: Math.max(right - left, 0), height: Math.max(bottom - top, 0),
  });
  const margins = (text) => {
    const parts = String(text ?? "0px").trim().split(/\s+/).map((part) => {
      const found = /^(-?[\d.]+)(px|%)?$/.exec(part);
      if (!found) throw new SyntaxError("rootMargin must be in pixels or percent.");
      return { value: Number(found[1]), percent: found[2] === "%" };
    });
    if (parts.length < 1 || parts.length > 4) throw new SyntaxError("rootMargin takes one to four values.");
    const [top, right = top, bottom = top, left = right] = parts;
    return [top, right, bottom, left];
  };

  // What an observer reports. A page asks whether these exist, and what their prototypes
  // have, before it trusts the observers: YouTube puts its own IntersectionObserver in
  // otherwise, one that measures every element it watches after every change to the page.
  let making = false;
  const entry = (kind, facts) => {
    making = true;
    try { return new kind(facts); } finally { making = false; }
  };
  class IntersectionObserverEntry {
    #facts;
    constructor(facts) {
      if (!making) throw new TypeError("Illegal constructor");
      this.#facts = facts;
    }
    get target() { return this.#facts.target; }
    get isIntersecting() { return this.#facts.isIntersecting; }
    get intersectionRatio() { return this.#facts.intersectionRatio; }
    get time() { return this.#facts.time; }
    get boundingClientRect() { return this.#facts.boundingClientRect; }
    get intersectionRect() { return this.#facts.intersectionRect; }
    get rootBounds() { return this.#facts.rootBounds; }
    get isVisible() { return false; }
  }
  class ResizeObserverEntry {
    #facts;
    constructor(facts) {
      if (!making) throw new TypeError("Illegal constructor");
      this.#facts = facts;
    }
    get target() { return this.#facts.target; }
    get contentRect() { return this.#facts.contentRect; }
    get borderBoxSize() { return this.#facts.size; }
    get contentBoxSize() { return this.#facts.size; }
    get devicePixelContentBoxSize() { return this.#facts.size; }
  }

  class IntersectionObserver {
    #callback; #margins; #targets = new Map(); #queued = [];
    constructor(callback, options = {}) {
      if (typeof callback !== "function") throw new TypeError("IntersectionObserver needs a function.");
      this.#callback = callback;
      this.root = options.root ?? null;
      this.#margins = margins(options.rootMargin);
      this.rootMargin = this.#margins.map((side) => side.value + (side.percent ? "%" : "px")).join(" ");
      const thresholds = [].concat(options.threshold ?? 0).map(Number).sort((a, b) => a - b);
      if (thresholds.some((value) => !(value >= 0 && value <= 1))) throw new RangeError("A threshold is between 0 and 1.");
      this.thresholds = thresholds;
    }
    observe(target) {
      if (!target || target.nodeType !== 1) throw new TypeError("IntersectionObserver watches elements.");
      if (this.#targets.has(target)) return;
      this.#targets.set(target, { index: -1, intersecting: false });
      started(this);
      soon(0);
    }
    unobserve(target) {
      this.#targets.delete(target);
      if (!this.#targets.size) stopped(this);
    }
    disconnect() {
      this.#targets.clear();
      this.#queued = [];
      stopped(this);
    }
    takeRecords() { return this.#queued.splice(0); }
    [check]() {
      const root = this.root && this.root.nodeType === 1 ? this.root.getBoundingClientRect() : box(0, 0, innerWidth, innerHeight);
      const [top, right, bottom, left] = this.#margins.map((side, at) =>
        side.percent ? side.value / 100 * (at % 2 ? root.width : root.height) : side.value);
      const bounds = box(root.left - left, root.top - top, root.right + right, root.bottom + bottom);
      for (const [target, was] of this.#targets) {
        const rect = target.getBoundingClientRect();
        const empty = !rect.width && !rect.height;
        const across = box(Math.max(rect.left, bounds.left), Math.max(rect.top, bounds.top),
          Math.min(rect.right, bounds.right), Math.min(rect.bottom, bounds.bottom));
        const intersecting = across.right >= across.left && across.bottom >= across.top && (!empty || drawn(target));
        const area = rect.width * rect.height;
        const ratio = !intersecting ? 0 : area ? across.width * across.height / area : 1;
        const index = intersecting ? this.thresholds.filter((value) => value <= ratio).length : 0;
        if (index === was.index && intersecting === was.intersecting) continue;
        was.index = index;
        was.intersecting = intersecting;
        this.#queued.push(entry(IntersectionObserverEntry, {
          target, isIntersecting: intersecting, intersectionRatio: ratio, time: __blitz_now(), boundingClientRect: rect,
          intersectionRect: intersecting ? across : box(0, 0, 0, 0), rootBounds: bounds,
        }));
      }
      if (this.#queued.length) this.#callback(this.#queued.splice(0), this);
    }
  }

  class ResizeObserver {
    #callback; #targets = new Map();
    constructor(callback) {
      if (typeof callback !== "function") throw new TypeError("ResizeObserver needs a function.");
      this.#callback = callback;
    }
    observe(target) {
      if (!target || target.nodeType !== 1) throw new TypeError("ResizeObserver watches elements.");
      if (this.#targets.has(target)) return;
      this.#targets.set(target, { width: 0, height: 0 });
      started(this);
      soon(0);
    }
    unobserve(target) {
      this.#targets.delete(target);
      if (!this.#targets.size) stopped(this);
    }
    disconnect() {
      this.#targets.clear();
      stopped(this);
    }
    [check]() {
      const entries = [];
      for (const [target, was] of this.#targets) {
        const rect = target.getBoundingClientRect();
        if (rect.width === was.width && rect.height === was.height) continue;
        was.width = rect.width;
        was.height = rect.height;
        const size = [{ inlineSize: rect.width, blockSize: rect.height }];
        entries.push(entry(ResizeObserverEntry, { target, contentRect: box(0, 0, rect.width, rect.height), size }));
      }
      if (entries.length) this.#callback(entries, this);
    }
  }

  return {
    IntersectionObserver,
    IntersectionObserverEntry,
    ResizeObserver,
    ResizeObserverEntry,
    PerformanceObserver: class PerformanceObserver {
      static supportedEntryTypes = [];
      observe() {} disconnect() {} takeRecords() { return []; }
    },
  };
})()
