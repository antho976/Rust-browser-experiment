// The observers of layout. Neither watches anything yet. So that a page waiting to be told
// its content is on screen does not wait forever, IntersectionObserver reports each element
// as fully visible once, and ResizeObserver reports each element's size once.
// (`MutationObserver` is real: prelude/reactions.js.)
// Compiled the first time a page names one of them.
(() => {
  "use strict";
  const later = (run) => setTimeout(run, 0);
  return {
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
  };
})()
