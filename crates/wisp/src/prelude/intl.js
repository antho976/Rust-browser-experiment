// `Intl`, where the engine's own falls short. Its number formatter throws for a number
// that is not finite (YouTube formats one on its watch page), writes a percentage as the
// bare fraction, and has no `formatToParts`. Each is mended on top of what it does have.
// Compiled the first time a page names `Intl`.
//
// Not here: `Intl.RelativeTimeFormat`, currencies and units (the engine refuses them), and
// the word-breaking data of `Intl.Segmenter`.
(() => {
  "use strict";
  const Intl = __blitz_intl;
  const NumberFormat = Intl.NumberFormat;
  const proto = NumberFormat.prototype;
  const realFormat = Object.getOwnPropertyDescriptor(proto, "format").get;

  // Where a locale puts the percent sign: after a space in much of Europe, in front in
  // Turkish, against the number elsewhere.
  const spaced = new Set("de es ru sv da nb no fi cs sk uk bg ro sl hr sr lt be is".split(" "));
  const percent = (language, text) => {
    if (language === "tr" || language === "eu") return text.startsWith("-") ? "-%" + text.slice(1) : "%" + text;
    if (language === "fr") return text + " %";
    return text + (spaced.has(language) ? " %" : "%");
  };

  const facts = new WeakMap(); // formatter -> { format, percent, language }
  const fact = (formatter) => {
    let known = facts.get(formatter);
    if (!known) {
      const real = realFormat.call(formatter); // throws for what is not a formatter
      const options = formatter.resolvedOptions();
      const isPercent = options.style === "percent";
      const language = String(options.locale).split("-")[0];
      const format = (value) => {
        if (typeof value !== "bigint") {
          const number = Number(value);
          if (number !== number) return "NaN";
          if (number === Infinity || number === -Infinity) {
            const sign = number < 0 ? "-" : "";
            return isPercent ? percent(language, sign + "∞") : sign + "∞";
          }
          if (isPercent) return percent(language, real(number * 100));
        } else if (isPercent) {
          return percent(language, real(value * 100n));
        }
        return real(value);
      };
      facts.set(formatter, known = { format, isPercent, language, decimal: null });
    }
    return known;
  };
  Object.defineProperty(proto, "format", { configurable: true, get() { return fact(this).format; } });

  // The pieces of a formatted number, read back out of the text: digits before the decimal
  // mark are the integer, those after it the fraction, and what stands between runs of
  // digits before it separates groups.
  const pieces = (formatter, value) => {
    const known = fact(formatter);
    const text = known.format(value);
    if (text === "NaN") return [{ type: "nan", value: text }];
    known.decimal ??= (new NumberFormat(formatter.resolvedOptions().locale).format(1.5).match(/[^\d]/u) ?? ["."])[0];
    const parts = [];
    const push = (type, value) => {
      const last = parts[parts.length - 1];
      if (last && last.type === type && type !== "group") last.value += value;
      else parts.push({ type, value });
    };
    const chars = [...text];
    const lastDigit = chars.findLastIndex((char) => /\p{Nd}/u.test(char));
    let fraction = false;
    chars.forEach((char, at) => {
      if (/\p{Nd}/u.test(char)) push(fraction ? "fraction" : "integer", char);
      else if (char === "∞") push("infinity", char);
      else if (char === "-" || char === "−") push("minusSign", char);
      else if (char === "+") push("plusSign", char);
      else if (char === "%" || char === "٪") push("percentSign", char);
      else if (at < lastDigit && char === known.decimal && !fraction && /\p{Nd}/u.test(chars[at + 1] ?? "")) { fraction = true; push("decimal", char); }
      else if (at < lastDigit && !fraction && parts.length && parts[parts.length - 1].type === "integer") push("group", char);
      else push(/\p{L}/u.test(char) ? "compact" : "literal", char);
    });
    return parts;
  };
  if (!("formatToParts" in proto)) {
    Object.defineProperty(proto, "formatToParts", {
      configurable: true, writable: true,
      value: function formatToParts(value) { return pieces(this, value); },
    });
  }
  return { Intl };
})()
