// XMLHttpRequest, on top of `fetch()`. Compiled the first time a page names it.
// What it lacks: upload progress, `responseType` "blob" and "document", and a request that
// holds the page (`open(method, url, false)`) to anywhere but the page's own origin.
(() => {
  "use strict";
  class XMLHttpRequestEventTarget extends EventTarget {}
  class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
  const UNSENT = 0, OPENED = 1, HEADERS_RECEIVED = 2, LOADING = 3, DONE = 4;

  class XMLHttpRequest extends XMLHttpRequestEventTarget {
    #method = "GET"; #url = ""; #wait = false; #headers = []; #answered = []; #sending = null; #text = ""; #parsed;
    constructor() {
      super();
      this.readyState = UNSENT;
      this.status = 0;
      this.statusText = "";
      this.responseURL = "";
      this.responseType = "";
      this.timeout = 0;
      this.withCredentials = false;
      this.upload = new XMLHttpRequestUpload();
    }
    #tell(type, loaded = this.#text.length) {
      const event = new Event(type);
      Object.defineProperties(event, {
        lengthComputable: { value: false }, loaded: { value: loaded }, total: { value: 0 },
      });
      this.dispatchEvent(event);
    }
    #state(state) {
      this.readyState = state;
      this.dispatchEvent(new Event("readystatechange"));
    }
    #fail(type) {
      this.#sending = null;
      this.status = 0;
      this.statusText = "";
      this.#text = "";
      this.#state(DONE);
      this.#tell(type, 0);
      this.#tell("loadend", 0);
    }
    #done(status, statusText, url, headers, text) {
      this.#sending = null;
      this.status = status;
      this.statusText = statusText;
      this.responseURL = url;
      this.#answered = headers;
      this.#state(HEADERS_RECEIVED);
      this.#text = text;
      this.#parsed = undefined;
      this.#state(LOADING);
      this.#tell("progress");
      this.#state(DONE);
      this.#tell("load");
      this.#tell("loadend");
    }
    open(method, url, wait = true) {
      this.#method = String(method).toUpperCase();
      this.#url = new URL(String(url), document.baseURI).href;
      this.#wait = wait === false;
      this.#headers = [];
      this.#answered = [];
      this.#sending = null;
      this.#text = "";
      this.status = 0;
      this.statusText = "";
      this.#state(OPENED);
    }
    setRequestHeader(name, value) {
      if (this.readyState !== OPENED || this.#sending) throw new DOMException("The object's state must be OPENED.", "InvalidStateError");
      this.#headers.push([String(name), String(value)]);
    }
    overrideMimeType() {}
    send(body = null) {
      if (this.readyState !== OPENED || this.#sending) throw new DOMException("The object's state must be OPENED.", "InvalidStateError");
      const bodiless = this.#method === "GET" || this.#method === "HEAD";
      if (this.#wait) {
        // The page waits. Only a plain read of the page's own origin can be made this way.
        if (!bodiless) throw new DOMException("A request that holds the page can only read.", "NetworkError");
        let answer;
        try { answer = __blitz_fetch_sync(this.#url); } catch (error) { this.#fail("error"); throw new DOMException(String(error.message || error), "NetworkError"); }
        this.#done(answer[0], answer[0] === 200 ? "OK" : "", answer[1], [], this.#method === "HEAD" ? "" : answer[2]);
        return;
      }
      const stop = new AbortController();
      const sending = this.#sending = { stop, timer: 0 };
      this.#tell("loadstart", 0);
      if (this.timeout > 0) {
        sending.timer = setTimeout(() => { if (this.#sending === sending) { stop.abort(); this.#fail("timeout"); } }, this.timeout);
      }
      fetch(this.#url, { method: this.#method, headers: this.#headers, body: bodiless ? undefined : body ?? undefined, signal: stop.signal })
        .then((answer) => answer.text().then((text) => {
          if (this.#sending !== sending) return;
          clearTimeout(sending.timer);
          this.#done(answer.status, answer.statusText, answer.url, [...answer.headers], text);
        }))
        .catch(() => {
          if (this.#sending !== sending) return;
          clearTimeout(sending.timer);
          this.#fail("error");
        });
    }
    abort() {
      const sending = this.#sending;
      if (sending) {
        clearTimeout(sending.timer);
        sending.stop.abort();
        this.#fail("abort");
      }
      this.readyState = UNSENT;
    }
    getResponseHeader(name) {
      name = String(name).toLowerCase();
      const values = this.#answered.filter(([known]) => known === name).map(([, value]) => value);
      return values.length ? values.join(", ") : null;
    }
    getAllResponseHeaders() { return this.#answered.map(([name, value]) => name + ": " + value + "\r\n").join(""); }
    get responseText() {
      if (this.responseType !== "" && this.responseType !== "text") throw new DOMException("responseText is only for a text response.", "InvalidStateError");
      return this.#text;
    }
    get responseXML() { return null; }
    get response() {
      switch (this.responseType) {
        case "": case "text": return this.#text;
        case "json":
          if (this.readyState !== DONE) return null;
          if (this.#parsed === undefined) { try { this.#parsed = JSON.parse(this.#text); } catch (error) { this.#parsed = null; } }
          return this.#parsed;
        case "arraybuffer": return this.readyState === DONE ? new TextEncoder().encode(this.#text).buffer : null;
        default: return null;
      }
    }
  }
  for (const [name, value] of Object.entries({ UNSENT, OPENED, HEADERS_RECEIVED, LOADING, DONE })) {
    Object.defineProperty(XMLHttpRequest, name, { value, enumerable: true });
    Object.defineProperty(XMLHttpRequest.prototype, name, { value, enumerable: true });
  }
  return { XMLHttpRequest, XMLHttpRequestEventTarget, XMLHttpRequestUpload };
})()
