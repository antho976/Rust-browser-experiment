    // DOM interface objects (`Node`, `Element`, ...) wired up to the native
    // wrapper prototypes so that constants and `instanceof` checks work.
    const makeInterface = (name, proto) => {
        const iface = function () {
            throw new TypeError("Illegal constructor");
        };
        Object.defineProperty(iface, "name", { value: name, configurable: true });
        iface.prototype = proto;
        Object.defineProperty(proto, "constructor", {
            value: iface,
            writable: true,
            configurable: true,
        });
        return iface;
    };

    const documentProto = Object.getPrototypeOf(document);
    const nodeProto = Object.getPrototypeOf(documentProto);
    globalThis.Node = makeInterface("Node", nodeProto);
    globalThis.Document = makeInterface("Document", documentProto);
    globalThis.HTMLDocument = globalThis.Document;

    // Stub constructors for interfaces referenced by `instanceof` probes
    // (e.g. React probes `x instanceof HTMLInputElement`); without them such
    // probes throw "right-hand side of 'instanceof' is not an object". All
    // blitz-vibey-script elements share a single prototype, so tag-specific
    // interfaces cannot be truthfully modelled: these always answer false.
    // `Window`: the global object's interface (`window instanceof Window`).
    // Feature-detection code (and WPT's idlharness) uses `'Window' in self`
    // to tell a window global from a worker or ShadowRealm global.
    if (typeof globalThis.Window === "undefined") {
        const windowProto = Object.create(Object.getPrototypeOf(globalThis));
        Object.setPrototypeOf(globalThis, windowProto);
        globalThis.Window = makeInterface("Window", windowProto);
    }

    // wisp: these four name the prototypes text, comments and fragments really have, and
    // three of them can be made with `new`.
    let everyElement;
    {
        const protos = __blitz_protos;
        delete globalThis.__blitz_protos;
        // The prototype every element has. (The root element's own may be its tag's.)
        everyElement = protos.Element;
        delete protos.Element;
        const makers = {
            Text: (data) => document.createTextNode(data === undefined ? "" : data),
            Comment: (data) => document.createComment(data === undefined ? "" : data),
            DocumentFragment: () => document.createDocumentFragment(),
        };
        for (const name in protos) {
            const make = makers[name];
            const iface = function (data) {
                if (!make || !new.target) throw new TypeError("Illegal constructor");
                return make(data);
            };
            Object.defineProperty(iface, "name", { value: name, configurable: true });
            iface.prototype = protos[name];
            Object.defineProperty(protos[name], "constructor", { value: iface, writable: true, configurable: true });
            globalThis[name] = iface;
        }
    }

    for (const name of [
        "EventTarget", "CharacterData", "Text", "Comment", "DocumentFragment",
        "HTMLInputElement", "HTMLTextAreaElement", "HTMLSelectElement",
        "HTMLButtonElement", "HTMLAnchorElement", "HTMLIFrameElement",
        "HTMLImageElement", "SVGElement",
        "Event", "CustomEvent", "UIEvent", "MouseEvent", "PointerEvent",
        "KeyboardEvent", "InputEvent", "FocusEvent", "SubmitEvent",
        "AnimationEvent", "TransitionEvent",
    ]) {
        if (typeof globalThis[name] === "undefined") {
            globalThis[name] = makeInterface(name, {});
        }
    }
    // wisp: `new Event(...)` and friends, and `dispatchEvent`. `Event.prototype` is the
    // prototype the engine's own events have, so those are `instanceof Event` too.
    {
        const eventProto = Object.getPrototypeOf(__blitz_event_new("x", false, false));
        const make = __blitz_event_new;
        const dispatch = __blitz_event_dispatch;
        const Event = function Event(type, init) {
            if (!new.target) throw new TypeError("Failed to construct 'Event': use 'new'");
            if (arguments.length === 0) throw new TypeError("Failed to construct 'Event': 1 argument required");
            const event = make(String(type), Boolean(init?.bubbles), Boolean(init?.cancelable));
            Object.setPrototypeOf(event, new.target.prototype);
            if (init?.composed) event.composed = true;
            return event;
        };
        Event.prototype = eventProto;
        Object.defineProperty(eventProto, "constructor", { value: Event, writable: true, configurable: true });
        Object.assign(Event, { NONE: 0, CAPTURING_PHASE: 1, AT_TARGET: 2, BUBBLING_PHASE: 3 });
        globalThis.Event = Event;

        // Each subclass copies the members of its init dictionary onto the event.
        const subclass = (name, Parent, fields) => {
            const Sub = {
                [name]: class extends Parent {
                    constructor(type, init) {
                        super(type, init);
                        for (const [field, fallback] of Object.entries(fields)) {
                            const value = init?.[field];
                            Object.defineProperty(this, field, {
                                value: value === undefined ? fallback : value,
                                writable: true, enumerable: true, configurable: true,
                            });
                        }
                    }
                },
            }[name];
            // The engine gives its own events of this kind the same prototype.
            globalThis[name] = Sub;
            return Sub;
        };
        const modifiers = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
        subclass("CustomEvent", Event, { detail: null });
        const UIEvent = subclass("UIEvent", Event, { view: null, detail: 0 });
        const MouseEvent = subclass("MouseEvent", UIEvent, {
            screenX: 0, screenY: 0, clientX: 0, clientY: 0, button: 0, buttons: 0,
            relatedTarget: null, ...modifiers,
        });
        subclass("PointerEvent", MouseEvent, { pointerId: 0, pointerType: "", isPrimary: false });
        subclass("KeyboardEvent", UIEvent, {
            key: "", code: "", location: 0, repeat: false, isComposing: false, ...modifiers,
        });
        subclass("InputEvent", UIEvent, { data: null, inputType: "", isComposing: false });
        subclass("FocusEvent", UIEvent, { relatedTarget: null });
        subclass("SubmitEvent", Event, { submitter: null });
        subclass("AnimationEvent", Event, { animationName: "", elapsedTime: 0, pseudoElement: "" });
        subclass("TransitionEvent", Event, { propertyName: "", elapsedTime: 0, pseudoElement: "" });
        subclass("HashChangeEvent", Event, { oldURL: "", newURL: "" });
        subclass("PopStateEvent", Event, { state: null });
        subclass("ErrorEvent", Event, { message: "", filename: "", lineno: 0, colno: 0, error: null });

        const dispatchEvent = function dispatchEvent(event) {
            return dispatch(this === undefined || this === null ? globalThis : this, event);
        };
        Object.defineProperty(nodeProto, "dispatchEvent", { value: dispatchEvent, writable: true, configurable: true });
        globalThis.dispatchEvent = function (event) { return dispatch(globalThis, event); };
    }

    if (document.documentElement) {
        const elementProto = everyElement;
        globalThis.Element = makeInterface("Element", elementProto);
        globalThis.HTMLElement = globalThis.Element;

        // wisp: `classList` is the embedder's (Wisp: prelude/lists.js). Upstream's made an
        // object and ten functions on every read, and could not be iterated.
        // `dataset` (DOMStringMap), backed by `data-*` attributes
        Object.defineProperty(elementProto, "dataset", {
            configurable: true,
            get() {
                const el = this;
                const toAttr = (prop) =>
                    "data-" + prop.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
                return new Proxy(Object.create(null), {
                    get(_, prop) {
                        if (typeof prop !== "string") return undefined;
                        const value = el.getAttribute(toAttr(prop));
                        return value === null ? undefined : value;
                    },
                    set(_, prop, value) {
                        if (typeof prop === "string") el.setAttribute(toAttr(prop), String(value));
                        return true;
                    },
                    has(_, prop) {
                        return typeof prop === "string" && el.getAttribute(toAttr(prop)) !== null;
                    },
                    deleteProperty(_, prop) {
                        if (typeof prop === "string") el.removeAttribute(toAttr(prop));
                        return true;
                    },
                });
            },
        });
    }
