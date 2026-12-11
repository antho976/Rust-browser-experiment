// `canvas.getContext("2d")`: a context that takes every call and draws nothing yet. It keeps
// what a script sets and gives it back (styles, the transform, the saved states), so code
// that prepares a drawing runs; what it draws is not shown, and what it reads back is
// transparent black. Text is measured by rule of thumb. There is no WebGL: asked for one, a
// canvas says it has none, as a browser without it does.
// Compiled the first time a page asks a canvas for a context.
(() => {
  "use strict";
  const illegal = () => { throw new TypeError("Illegal constructor"); };
  let making = false;

  class CanvasGradient { constructor() { if (!making) illegal(); } addColorStop() {} }
  class CanvasPattern { constructor() { if (!making) illegal(); } setTransform() {} }
  class ImageData {
    constructor(a, b, c) {
      if (typeof a === "object") { this.data = a; this.width = b; this.height = c ?? a.length / 4 / b; }
      else { this.width = a; this.height = b; this.data = new Uint8ClampedArray(Math.max(0, a * b * 4)); }
      this.colorSpace = "srgb";
    }
  }
  const pathCalls = "closePath moveTo lineTo bezierCurveTo quadraticCurveTo arc arcTo ellipse rect roundRect";
  class Path2D { addPath() {} }
  for (const name of pathCalls.split(" ")) Path2D.prototype[name] = function () {};

  const fresh = () => ({
    fillStyle: "#000000", strokeStyle: "#000000", lineWidth: 1, lineCap: "butt", lineJoin: "miter",
    miterLimit: 10, lineDashOffset: 0, font: "10px sans-serif", textAlign: "start",
    textBaseline: "alphabetic", direction: "ltr", letterSpacing: "0px", wordSpacing: "0px",
    fontKerning: "auto", globalAlpha: 1, globalCompositeOperation: "source-over",
    imageSmoothingEnabled: true, imageSmoothingQuality: "low", shadowBlur: 0,
    shadowColor: "rgba(0, 0, 0, 0)", shadowOffsetX: 0, shadowOffsetY: 0, filter: "none",
    dash: [], matrix: [1, 0, 0, 1, 0, 0],
  });
  const states = new WeakMap(); // context -> { now, saved, canvas, attributes }
  const of = (context) => {
    const state = states.get(context);
    if (!state) throw new TypeError("Illegal invocation");
    return state;
  };
  const times = ([a, b, c, d, e, f], [g, h, i, j, k, l]) =>
    [a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f];

  class CanvasRenderingContext2D {
    constructor() { if (!making) illegal(); }
    get canvas() { return of(this).canvas; }
    getContextAttributes() { return { ...of(this).attributes }; }
    save() { const state = of(this); state.saved.push({ ...state.now, dash: [...state.now.dash], matrix: [...state.now.matrix] }); }
    restore() { const state = of(this); if (state.saved.length) state.now = state.saved.pop(); }
    reset() { const state = of(this); state.now = fresh(); state.saved = []; }
    getTransform() {
      const [a, b, c, d, e, f] = of(this).now.matrix;
      return { a, b, c, d, e, f, m11: a, m12: b, m21: c, m22: d, m41: e, m42: f, is2D: true, isIdentity: a === 1 && b === 0 && c === 0 && d === 1 && e === 0 && f === 0 };
    }
    setTransform(a, b, c, d, e, f) {
      const now = of(this).now;
      if (a !== null && typeof a === "object") now.matrix = [a.a ?? 1, a.b ?? 0, a.c ?? 0, a.d ?? 1, a.e ?? 0, a.f ?? 0];
      else now.matrix = a === undefined ? [1, 0, 0, 1, 0, 0] : [a, b, c, d, e, f].map(Number);
    }
    resetTransform() { of(this).now.matrix = [1, 0, 0, 1, 0, 0]; }
    transform(a, b, c, d, e, f) { const now = of(this).now; now.matrix = times(now.matrix, [a, b, c, d, e, f].map(Number)); }
    translate(x, y) { this.transform(1, 0, 0, 1, x, y); }
    scale(x, y) { this.transform(x, 0, 0, y, 0, 0); }
    rotate(angle) { const cos = Math.cos(angle), sin = Math.sin(angle); this.transform(cos, sin, -sin, cos, 0, 0); }
    setLineDash(dash) { of(this).now.dash = [...dash].map(Number); }
    getLineDash() { return [...of(this).now.dash]; }
    measureText(text) {
      // No shaping yet: a little over half the font's size for each character.
      const size = parseFloat(/(\d+(?:\.\d+)?)px/.exec(of(this).now.font)?.[1] ?? "10");
      const width = [...String(text)].length * size * 0.55;
      return {
        width, actualBoundingBoxLeft: 0, actualBoundingBoxRight: width,
        actualBoundingBoxAscent: size * 0.8, actualBoundingBoxDescent: size * 0.2,
        fontBoundingBoxAscent: size * 0.9, fontBoundingBoxDescent: size * 0.25,
        emHeightAscent: size * 0.8, emHeightDescent: size * 0.2,
        hangingBaseline: size * 0.8, alphabeticBaseline: 0, ideographicBaseline: -size * 0.2,
      };
    }
    createLinearGradient() { making = true; try { return new CanvasGradient(); } finally { making = false; } }
    createRadialGradient() { return this.createLinearGradient(); }
    createConicGradient() { return this.createLinearGradient(); }
    createPattern() { making = true; try { return new CanvasPattern(); } finally { making = false; } }
    createImageData(a, b) { return typeof a === "object" ? new ImageData(a.width, a.height) : new ImageData(Math.abs(a), Math.abs(b)); }
    getImageData(x, y, width, height) { return new ImageData(Math.abs(width), Math.abs(height)); }
    isPointInPath() { return false; }
    isPointInStroke() { return false; }
    isContextLost() { return false; }
  }
  const proto = CanvasRenderingContext2D.prototype;
  const drawing = pathCalls + " beginPath clearRect fillRect strokeRect fill stroke clip fillText strokeText drawImage putImageData drawFocusIfNeeded";
  for (const name of drawing.split(" ")) Object.defineProperty(proto, name, { value: function () { of(this); }, writable: true, configurable: true });
  for (const name of Object.keys(fresh())) {
    if (name === "dash" || name === "matrix") continue;
    Object.defineProperty(proto, name, {
      configurable: true, enumerable: true,
      get() { return of(this).now[name]; },
      set(value) {
        const now = of(this).now;
        // A style may be a gradient or a pattern; the rest are numbers, strings and flags,
        // and a value of another kind is ignored, as a browser ignores one it cannot read.
        if (name === "fillStyle" || name === "strokeStyle") { if (value !== null && value !== undefined) now[name] = value; }
        else if (typeof now[name] === "number") { if (Number.isFinite(Number(value))) now[name] = Number(value); }
        else if (typeof now[name] === "boolean") now[name] = Boolean(value);
        else now[name] = String(value);
      },
    });
  }

  const made = new WeakMap(); // canvas -> { kind, context }
  // 1x1, transparent: what an empty canvas would write, whatever its size.
  const blank = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR42mNgAAIAAAUAAen63NgAAAAASUVORK5CYII=";
  const canvas = (member, element, ...args) => {
    switch (member) {
      case "getContext": {
        const kind = String(args[0]);
        const known = made.get(element);
        if (known) return known.kind === kind ? known.context : null;
        if (kind !== "2d") return null;
        making = true;
        let context;
        try { context = new CanvasRenderingContext2D(); } finally { making = false; }
        const attributes = { alpha: true, colorSpace: "srgb", desynchronized: false, willReadFrequently: false, ...(typeof args[1] === "object" ? args[1] : null) };
        states.set(context, { now: fresh(), saved: [], canvas: element, attributes });
        made.set(element, { kind, context });
        return context;
      }
      case "toDataURL":
        return element.width > 0 && element.height > 0 ? blank : "data:,";
      case "toBlob":
        setTimeout(() => args[0]?.(null), 0);
        return undefined;
    }
    return undefined;
  };
  return { __blitz_canvas: canvas, CanvasRenderingContext2D, CanvasGradient, CanvasPattern, ImageData, Path2D };
})()
