// `performance.mark` and `performance.measure`: moments a page names and the spans between
// them, kept so that it can ask for them back. A page that only drops marks pays for a list;
// nothing here reports resources or navigation, and those lists are empty.
// Compiled the first time a page marks, measures or asks.
(() => {
  "use strict";
  let entries = [];
  let making = false;
  const facts = new WeakMap();
  class PerformanceEntry {
    constructor() { if (!making) throw new TypeError("Illegal constructor"); }
    get name() { return facts.get(this).name; }
    get entryType() { return facts.get(this).entryType; }
    get startTime() { return facts.get(this).startTime; }
    get duration() { return facts.get(this).duration; }
    get detail() { return facts.get(this).detail; }
    toJSON() { const { name, entryType, startTime, duration, detail } = facts.get(this); return { name, entryType, startTime, duration, detail }; }
  }
  class PerformanceMark extends PerformanceEntry {
    constructor(name, options = {}) {
      if (arguments.length === 0) throw new TypeError("PerformanceMark: a name is needed");
      making = true;
      try { super(); } finally { making = false; }
      const startTime = options.startTime === undefined ? performance.now() : Number(options.startTime);
      if (!(startTime >= 0)) throw new TypeError("PerformanceMark: '" + options.startTime + "' is not a time");
      facts.set(this, { name: String(name), entryType: "mark", startTime, duration: 0, detail: options.detail ?? null });
    }
  }
  class PerformanceMeasure extends PerformanceEntry {}
  const keep = (entry) => {
    // In order of when each began, as a browser's list is.
    let at = entries.length;
    while (at > 0 && entries[at - 1].startTime > entry.startTime) at--;
    entries.splice(at, 0, entry);
    return entry;
  };
  const moment = (given) => {
    if (typeof given === "number") return given;
    for (let at = entries.length - 1; at >= 0; at--) {
      if (entries[at].entryType === "mark" && entries[at].name === String(given)) return entries[at].startTime;
    }
    throw new DOMException("The mark '" + given + "' does not exist.", "SyntaxError");
  };
  const named = (type, name) => (entry) => (type === undefined || entry.entryType === type) && (name === undefined || entry.name === name);
  return {
    PerformanceEntry, PerformanceMark, PerformanceMeasure,
    mark(name, options) { return keep(new PerformanceMark(name, options)); },
    measure(name, start, end) {
      let from = 0, to, detail = null;
      if (start !== null && typeof start === "object") {
        detail = start.detail ?? null;
        if (start.start !== undefined) from = moment(start.start);
        if (start.end !== undefined) to = moment(start.end);
        if (start.duration !== undefined) {
          if (start.start === undefined && to !== undefined) from = to - start.duration;
          else if (to === undefined) to = from + start.duration;
        }
      } else {
        if (start !== undefined) from = moment(start);
        if (end !== undefined) to = moment(end);
      }
      to ??= performance.now();
      making = true;
      let entry;
      try { entry = new PerformanceMeasure(); } finally { making = false; }
      facts.set(entry, { name: String(name), entryType: "measure", startTime: from, duration: to - from, detail });
      return keep(entry);
    },
    clearMarks(name) { entries = entries.filter((entry) => !named("mark", name === undefined ? undefined : String(name))(entry)); },
    clearMeasures(name) { entries = entries.filter((entry) => !named("measure", name === undefined ? undefined : String(name))(entry)); },
    getEntries() { return [...entries]; },
    getEntriesByType(type) { return entries.filter(named(String(type))); },
    getEntriesByName(name, type) { return entries.filter(named(type === undefined ? undefined : String(type), String(name))); },
  };
})()
