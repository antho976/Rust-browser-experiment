// Which of a page's callbacks hold its thread: for WISP_JS_FIRST. Wraps timers, frames,
// promise reactions and event listeners, and records each one that runs longer than a
// second, with its source and where it was set from; and every stretch of two seconds or
// more in which nothing else could run.
//
//   WISP_JS_FIRST=bench/probes/slow-callbacks.js wisp --headless --settle 40000 --stats \
//     --eval "__seen.length + ' slow\n' + __seen.join('\n')" <page>
//
// The wrapping costs the page a little: take CPU readings without it.
(() => {
  globalThis.__seen = [];
  const realST = setTimeout, realSI = setInterval, now = () => performance.now();
  const timed = (kind, fn, made) => function (...args) {
    const t0 = now();
    try { return fn.apply(this, args); }
    finally { const took = now() - t0; if (took > 1000) __seen.push(kind + ' took ' + Math.round(took) + ' ms at ' + Math.round(t0) + ' ms; fn: ' + String(fn).replace(/\s+/g, ' ').slice(0, 160) + ' || from: ' + made); }
  };
  const where = () => String(new Error().stack).split('\n').slice(3, 7).map((l) => l.trim().slice(-110)).join(' < ');
  for (const name of ['setTimeout', 'setInterval', 'requestAnimationFrame', 'requestIdleCallback', 'queueMicrotask']) {
    const real = globalThis[name];
    globalThis[name] = function (fn, ...rest) { return typeof fn === 'function' ? real(timed(name, fn, where()), ...rest) : real(fn, ...rest); };
  }
  const then = Promise.prototype.then;
  Promise.prototype.then = function (a, b) { const made = where(); return then.call(this, typeof a === 'function' ? timed('then', a, made) : a, typeof b === 'function' ? timed('catch', b, made) : b); };
  const add = EventTarget.prototype.addEventListener;
  const wrapped = new WeakMap();
  EventTarget.prototype.addEventListener = function (type, fn, opts) {
    if (typeof fn !== 'function') return add.call(this, type, fn, opts);
    let w = wrapped.get(fn); if (!w) { w = timed('listener:' + type, fn, where()); wrapped.set(fn, w); }
    return add.call(this, type, w, opts);
  };
  const remove = EventTarget.prototype.removeEventListener;
  EventTarget.prototype.removeEventListener = function (type, fn, opts) { return remove.call(this, type, wrapped.get(fn) || fn, opts); };
  let last = now();
  realSI(() => { const t = now(); if (t - last > 2000) __seen.push('BLOCKED ' + Math.round(t - last) + ' ms, until ' + Math.round(t) + ' ms'); last = t; }, 100);
})();
