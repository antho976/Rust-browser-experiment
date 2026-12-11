// Interfaces a script names without making one: `x instanceof HTMLImageElement`. An element's
// prototype goes by its tag here, not by its interface, so none of these is a real class; but
// which element an interface names is known by its tag, so the question can be answered
// truthfully all the same, and each one's `prototype` is that of the first tag it names
// (`"loading" in HTMLImageElement.prototype`, the descriptor of `HTMLInputElement.prototype.value`).
// Compiled the first time a page names one of them.
(() => {
  "use strict";
  const made = {};
  const tags = new Map();
  const ordinary = Function.prototype[Symbol.hasInstance];
  const isOne = function (value) {
    const mine = tags.get(this);
    if (mine === undefined) return ordinary.call(this, value);
    return value instanceof Element && mine.includes(" " + value.localName + " ") && value.namespaceURI === "http://www.w3.org/1999/xhtml";
  };
  const make = (name) => {
    const stub = function () { throw new TypeError("Illegal constructor"); };
    Object.defineProperty(stub, "name", { value: name });
    stub.prototype = {};
    return (made[name] = stub);
  };
  for (const entry of ("Anchor:a Area:area Audio:audio Body:body BR:br Button:button Canvas:canvas Details:details " +
      "Dialog:dialog Div:div Form:form Head:head Heading:h1,h2,h3,h4,h5,h6 Html:html IFrame:iframe Image:img Input:input " +
      "Label:label LI:li Link:link Media:audio,video Meta:meta OList:ol Option:option Paragraph:p Pre:pre Script:script " +
      "Select:select Slot:slot Span:span Style:style Table:table Template:template TextArea:textarea Title:title " +
      "UList:ul Video:video").split(" ")) {
    const [name, list] = entry.split(":");
    const stub = make("HTML" + name + "Element");
    stub.prototype = __blitz_tag_proto(list.split(",")[0]);
    tags.set(stub, " " + list.replaceAll(",", " ") + " ");
    Object.defineProperty(stub, Symbol.hasInstance, { configurable: true, value: isOne });
  }
  // These name nothing that can be told apart yet: nothing is an instance of them.
  for (const name of ("HTMLUnknownElement SVGSVGElement ShadowRoot NodeList HTMLCollection CDATASection " +
      "ProcessingInstruction DocumentType Attr CSSStyleDeclaration MediaQueryList").split(" ")) make(name);
  // And these name one object each, or two.
  const only = {
    Location: () => [location], History: () => [history], Navigator: () => [navigator], Screen: () => [screen],
    Performance: () => [performance], Storage: () => [localStorage, sessionStorage],
  };
  for (const name in only) {
    Object.defineProperty(make(name), Symbol.hasInstance, { configurable: true, value: (value) => only[name]().includes(value) });
  }
  return made;
})()
