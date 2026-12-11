    // `fetch()`: a minimal Fetch API on top of the synchronous `__blitz_fetch_sync`
    // native (which goes through the document's ScriptFetcher). Bodies are
    // text-only; `Headers` is a simple case-insensitive map.
    if (typeof globalThis.fetch !== "function") {
        class Headers {
            #map = new Map();
            constructor(init) {
                if (init instanceof Headers) {
                    for (const [k, v] of init) this.append(k, v);
                } else if (Array.isArray(init)) {
                    for (const [k, v] of init) this.append(k, v);
                } else if (init && typeof init === "object") {
                    for (const k of Object.keys(init)) this.append(k, init[k]);
                }
            }
            append(name, value) {
                const key = String(name).toLowerCase();
                const existing = this.#map.get(key);
                this.#map.set(key, existing === undefined ? String(value) : existing + ", " + value);
            }
            set(name, value) { this.#map.set(String(name).toLowerCase(), String(value)); }
            get(name) { return this.#map.get(String(name).toLowerCase()) ?? null; }
            has(name) { return this.#map.has(String(name).toLowerCase()); }
            delete(name) { this.#map.delete(String(name).toLowerCase()); }
            forEach(cb, thisArg) { for (const [k, v] of this) cb.call(thisArg, v, k, this); }
            *entries() { yield* [...this.#map.entries()].sort((a, b) => (a[0] < b[0] ? -1 : 1)); }
            *keys() { for (const [k] of this.entries()) yield k; }
            *values() { for (const [, v] of this.entries()) yield v; }
            [Symbol.iterator]() { return this.entries(); }
        }

        class Response {
            #body;
            #bodyUsed = false;
            constructor(body = null, init = {}) {
                this.#body = body === null || body === undefined ? "" : String(body);
                const status = init.status === undefined ? 200 : Number(init.status);
                if (!Number.isInteger(status) || status < 200 || status > 599) {
                    throw new RangeError("The status provided (" + status + ") is outside the range [200, 599].");
                }
                Object.defineProperties(this, {
                    status: { value: status, enumerable: true },
                    statusText: { value: init.statusText === undefined ? "" : String(init.statusText), enumerable: true },
                    headers: { value: new Headers(init.headers), enumerable: true },
                    url: { value: init.url === undefined ? "" : String(init.url), enumerable: true },
                    type: { value: "basic", enumerable: true },
                    redirected: { value: false, enumerable: true },
                });
            }
            get ok() { return this.status >= 200 && this.status <= 299; }
            get bodyUsed() { return this.#bodyUsed; }
            #consume() {
                if (this.#bodyUsed) {
                    return Promise.reject(new TypeError("body stream already read"));
                }
                this.#bodyUsed = true;
                return Promise.resolve(this.#body);
            }
            text() { return this.#consume(); }
            json() { return this.#consume().then((text) => JSON.parse(text)); }
            arrayBuffer() { return this.#consume().then((text) => new TextEncoder().encode(text).buffer); }
            clone() {
                if (this.#bodyUsed) throw new TypeError("Response body is already used");
                return new Response(this.#body, {
                    status: this.status, statusText: this.statusText, headers: this.headers, url: this.url,
                });
            }
        }

        globalThis.Headers = Headers;
        globalThis.Response = Response;
        // wisp: fetches whose answer has not arrived, by the id `__blitz_fetch_begin` gave.
        const statusText = (status) => (status === 200 ? "OK" : status === 404 ? "Not Found" : "");
        const waiting = new Map();
        __blitz_fetch_settler((id, status, resolvedUrl, text, error, reason, headers) => {
            const pending = waiting.get(id);
            if (!pending) return;
            waiting.delete(id);
            if (error !== undefined) {
                pending.reject(new TypeError("Failed to fetch: " + error));
                return;
            }
            try {
                const pairs = [];
                for (let at = 0; at + 1 < (headers?.length ?? 0); at += 2) pairs.push([headers[at], headers[at + 1]]);
                // A status that carries no body cannot be given one.
                const empty = pending.head || status === 204 || status === 205 || status === 304;
                pending.resolve(new Response(empty ? null : text, {
                    status,
                    statusText: reason ?? statusText(status),
                    url: resolvedUrl,
                    headers: pairs,
                }));
            } catch (e) {
                pending.reject(e);
            }
        });

        // wisp: what a request sends as its body, and the type it has when none is named.
        const bodyOf = (body) => {
            if (body === null || body === undefined) return [null, null];
            if (typeof body === "string") return [body, "text/plain;charset=UTF-8"];
            if (typeof URLSearchParams === "function" && body instanceof URLSearchParams) {
                return [body.toString(), "application/x-www-form-urlencoded;charset=UTF-8"];
            }
            // Bytes stay bytes: a copy of them, as an `ArrayBuffer`.
            if (body instanceof ArrayBuffer) return [body.slice(0), null];
            if (ArrayBuffer.isView(body)) return [body.buffer.slice(body.byteOffset, body.byteOffset + body.byteLength), null];
            return [String(body), "text/plain;charset=UTF-8"];
        };

        // wisp: `Request`, and through it a method, headers, a body and a signal for `fetch()`.
        class Request {
            #body;
            constructor(input, init = {}) {
                const from = input instanceof Request ? input : null;
                let url = from ? from.url : String(input);
                try { url = new URL(url, document.baseURI).href; } catch (e) { /* the fetch itself says so */ }
                const [body, type] = init.body === undefined && from ? [from.#body, null] : bodyOf(init.body);
                const method = String(init.method ?? from?.method ?? "GET").toUpperCase();
                if (body !== null && (method === "GET" || method === "HEAD")) {
                    throw new TypeError("Request with GET/HEAD method cannot have body.");
                }
                const headers = new Headers(init.headers ?? from?.headers);
                if (type !== null && !headers.has("content-type")) headers.set("content-type", type);
                this.#body = body;
                Object.defineProperties(this, {
                    url: { value: url, enumerable: true },
                    method: { value: method, enumerable: true },
                    headers: { value: headers, enumerable: true },
                    signal: { value: init.signal ?? from?.signal ?? null, enumerable: true },
                    credentials: { value: String(init.credentials ?? from?.credentials ?? "same-origin"), enumerable: true },
                    mode: { value: String(init.mode ?? from?.mode ?? "cors"), enumerable: true },
                    cache: { value: String(init.cache ?? from?.cache ?? "default"), enumerable: true },
                    redirect: { value: String(init.redirect ?? from?.redirect ?? "follow"), enumerable: true },
                    referrer: { value: "about:client", enumerable: true },
                });
            }
            clone() { return new Request(this); }
            text() { return Promise.resolve(typeof this.#body === "string" ? this.#body : new TextDecoder().decode(this.#body ?? new ArrayBuffer(0))); }
            arrayBuffer() { return Promise.resolve(typeof this.#body === "string" ? new TextEncoder().encode(this.#body).buffer : (this.#body ?? new ArrayBuffer(0)).slice(0)); }
            json() { return this.text().then((text) => JSON.parse(text)); }
            static body(request) { return request.#body; }
        }
        const sent = Request.body;
        delete Request.body;
        globalThis.Request = Request;

        globalThis.fetch = function fetch(input, init) {
            return new Promise((resolve, reject) => {
                let request;
                try {
                    request = new Request(input, init);
                } catch (e) {
                    reject(e);
                    return;
                }
                const { method, signal } = request;
                if (signal?.aborted) {
                    reject(signal.reason);
                    return;
                }
                const head = method === "HEAD";
                try {
                    const headers = [];
                    for (const [name, value] of request.headers) headers.push(name, value);
                    // wisp: ask without waiting when the embedder can answer later.
                    const id = __blitz_fetch_begin(request.url, method, headers, sent(request) ?? undefined);
                    if (id !== null) {
                        waiting.set(id, { resolve, reject, head });
                        // The request itself runs on; the page just stops listening for it.
                        signal?.addEventListener?.("abort", () => {
                            if (waiting.delete(id)) reject(signal.reason);
                        }, { once: true });
                        return;
                    }
                    if (method !== "GET" && !head) {
                        reject(new TypeError("fetch: only GET and HEAD requests are supported"));
                        return;
                    }
                    const [status, resolvedUrl, text] = __blitz_fetch_sync(request.url);
                    resolve(new Response(head ? "" : text, {
                        status,
                        statusText: statusText(status),
                        url: resolvedUrl,
                    }));
                } catch (e) {
                    reject(e);
                }
            });
        };
    }
