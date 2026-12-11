// What a React error boundary is holding. A page built with React catches what its
// components throw and shows a message of its own ("Unable to load page"): no error reaches
// the window, and a load reports none. This finds the element with that message and walks
// up React's own tree to the component that caught the error.
//
//   wisp --headless --settle 5000 --eval "$(cat bench/probes/react-boundary.js)" <page>
//
// For another message, put `wispBoundaryText = "..."` in a file named by WISP_JS_FIRST.
(() => {
  const out = [];
  const all = [...document.querySelectorAll('*')].filter((e) => e.children.length === 0 && new RegExp(globalThis.wispBoundaryText || 'Unable to load page').test(e.textContent));
  if (!all.length) return 'no such text on the page';
  const node = all[0];
  const key = Object.keys(node).find((k) => k.startsWith('__reactFiber$'));
  if (!key) return 'no fiber on ' + node.tagName + ' keys: ' + Object.keys(node).join(',');
  const show = (v) => { try { if (v && typeof v === 'object' && ('message' in v || 'stack' in v)) return 'ERROR ' + v.name + ': ' + v.message + ' @ ' + String(v.stack).split('\n').slice(0, 6).map((l) => l.trim()).join(' < '); return String(JSON.stringify(v)).slice(0, 160); } catch (e) { return typeof v; } };
  let fiber = node[key], depth = 0;
  while (fiber && depth < 80) {
    const inst = fiber.stateNode;
    if (inst && inst.state && typeof inst.state === 'object' && !(inst instanceof Node)) {
      out.push(depth + ' class ' + (fiber.type && fiber.type.name) + ' state: ' + Object.keys(inst.state).map((k) => k + '=' + show(inst.state[k])).join('; '));
    }
    fiber = fiber.return; depth++;
  }
  return out.join('\n') || 'no class component with state above it (' + depth + ' fibers)';
})()
