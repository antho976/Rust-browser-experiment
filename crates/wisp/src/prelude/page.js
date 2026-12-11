// The page's own small stores and questions: `document.cookie`, `localStorage`,
// `sessionStorage` and `matchMedia`. Compiled the first time a page touches one of them.
(() => {
  "use strict";

  // `document.cookie`: a jar the page's scripts can read and write for as long as the page
  // lives. It is not the network's jar: what is set here is not sent to the server, and what
  // the server set is not seen here.
  const members = (() => {
    const jar = new Map();
    const cookie = {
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
    };
    return { cookie };
  })();

  // `localStorage` and `sessionStorage` keep what a page stores for as long as the page lives,
  // which is what a private window does; nothing reaches the disk yet.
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

  // `matchMedia`, for the questions scripts ask in practice: sizes of the window and what the
  // person prefers. A feature it does not know does not match.
  const matchMedia = (() => {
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
    const ask = (query) => {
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
    return ask;
  })();

  return { document: members, localStorage: storage(), sessionStorage: storage(), matchMedia };
})()
