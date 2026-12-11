// `crypto`: random values from the system, and identifiers made of them. `crypto.subtle`
// (hashing, keys, signatures) is not here yet, and a page that asks finds it absent.
// Compiled the first time a page names `crypto`.
(() => {
  "use strict";
  const random = __blitz_random;
  const whole = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, BigInt64Array, BigUint64Array];
  const Crypto = function Crypto() { throw new TypeError("Illegal constructor"); };
  Crypto.prototype = {
    constructor: Crypto,
    getRandomValues(view) {
      if (!whole.some((kind) => view instanceof kind)) {
        throw new DOMException("The provided ArrayBufferView is not an array of whole numbers.", "TypeMismatchError");
      }
      if (view.byteLength > 65536) {
        throw new DOMException("More than 65,536 bytes of random values were asked for at once.", "QuotaExceededError");
      }
      new Uint8Array(view.buffer, view.byteOffset, view.byteLength).set(random(view.byteLength));
      return view;
    },
    randomUUID() {
      const bytes = random(16);
      bytes[6] = (bytes[6] & 0x0f) | 0x40;
      bytes[8] = (bytes[8] & 0x3f) | 0x80;
      const hex = bytes.map((byte) => byte.toString(16).padStart(2, "0")).join("");
      return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
    },
  };
  return { Crypto, crypto: Object.create(Crypto.prototype) };
})()
