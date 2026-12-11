// What `element.attributes` can do beyond being a list: a NamedNodeMap answers by name.
//
// Not there: the map is as the attributes were when it was read, not live.
// Compiled the first time a page reads `attributes`.
(() => {
  "use strict";
  const owner = Symbol("owner");
  const NamedNodeMap = function NamedNodeMap() { throw new TypeError("Illegal constructor"); };
  const named = (map, name) => map.find((attribute) => attribute.name === name) ?? null;
  NamedNodeMap.prototype = Object.create(Array.prototype, Object.getOwnPropertyDescriptors({
    constructor: NamedNodeMap,
    item(index) { return this[index] ?? null; },
    getNamedItem(name) { return named(this, String(name).toLowerCase()); },
    getNamedItemNS(namespace, name) { return named(this, String(name)); },
    setNamedItem(attribute) {
      const before = named(this, attribute.name);
      this[owner].setAttribute(attribute.name, attribute.value);
      return before;
    },
    removeNamedItem(name) {
      const before = named(this, String(name).toLowerCase());
      if (!before) throw new DOMException("No such attribute.", "NotFoundError");
      this[owner].removeAttribute(before.name);
      return before;
    },
  }));
  // The bindings give a plain array of the attributes: make it answer by name as well.
  const attributes = (element, plain) => {
    Object.setPrototypeOf(plain, NamedNodeMap.prototype);
    Object.defineProperty(plain, owner, { value: element });
    for (const attribute of plain) {
      attribute.ownerElement = element;
      if (!(attribute.name in plain)) Object.defineProperty(plain, attribute.name, { value: attribute, configurable: true });
    }
    return plain;
  };

  return { NamedNodeMap, attributes };
})()
