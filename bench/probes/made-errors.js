// Every error a page's scripts make, caught or not, with where: for WISP_JS_FIRST, which
// runs a file before any of the page's own scripts.
//
//   WISP_JS_FIRST=bench/probes/made-errors.js wisp --headless --settle 5000 \
//     --eval "__seen.length + ' made\n' + __seen.slice(0, 20).join('\n')" <page>
//
// It sees errors made with `new Error(...)` in script, not those the engine throws itself
// (a call on undefined): for those, bench/probes/react-boundary.js, or the window's own count.
(() => {
  globalThis.__seen = [];
  const note = (what, error) => { try { __seen.push(what + ': ' + String(error && error.message).slice(0, 300) + ' @ ' + String(error && error.stack).split('\n').filter((l) => !/native\)|Wrapped/.test(l)).slice(0, 3).map((l) => l.trim()).join(' < ')); } catch (e) {} };
  // Every Error made, with where: a framework that catches its own errors still makes them.
  const Real = Error;
  const kinds = ['Error', 'TypeError', 'ReferenceError', 'RangeError', 'SyntaxError'];
  for (const kind of kinds) {
    const Base = globalThis[kind];
    const Wrapped = function (...args) {
      const error = new.target ? Reflect.construct(Base, args, new.target) : Base(...args);
      note('made ' + kind, error);
      return error;
    };
    Wrapped.prototype = Base.prototype;
    Object.setPrototypeOf(Wrapped, Base);
    try { Object.defineProperty(Base.prototype, 'constructor', { value: Wrapped, writable: true, configurable: true }); } catch (e) {}
    globalThis[kind] = Wrapped;
  }
  addEventListener('unhandledrejection', (event) => note('unhandled rejection', event.reason));
  addEventListener('error', (event) => note('error event', event.error || event.message));
})();
