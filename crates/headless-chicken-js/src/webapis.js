// Web APIs many pages never touch: AbortController, FormData, text codecs,
// streams, MessageChannel, Blob and Web Animations. Loaded the first time a
// page uses one.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { EventTarget, Event, F, UIEvent, MouseEvent, Node, HTMLElement, document } = I;

  class AbortSignal extends EventTarget {
    constructor() {
      super();
      this.aborted = false;
      this.reason = undefined;
      this.onabort = null;
    }
    throwIfAborted() {
      if (this.aborted) throw this.reason;
    }
    static abort(reason) {
      const c = new AbortController();
      c.abort(reason);
      return c.signal;
    }
    static timeout(ms) {
      const c = new AbortController();
      setTimeout(() => c.abort(new DOMException("signal timed out", "TimeoutError")), ms);
      return c.signal;
    }
    static any(signals) {
      const c = new AbortController();
      for (const s of signals) {
        if (s.aborted) c.abort(s.reason);
        else s.addEventListener("abort", () => c.abort(s.reason), { once: true });
      }
      return c.signal;
    }
  }
  class AbortController {
    constructor() {
      this.signal = new AbortSignal();
    }
    abort(reason) {
      if (this.signal.aborted) return;
      this.signal.aborted = true;
      this.signal.reason = reason ?? new DOMException("signal is aborted without reason", "AbortError");
      this.signal.dispatchEvent(new Event("abort"));
    }
  }
  class FormData {
    constructor(form, submitter = null) {
      this._e = [];
      if (form) {
        for (const pair of I.automation().formFields(form, submitter).split("&")) {
          if (!pair) continue;
          const [k, v = ""] = pair.split("=").map((x) => decodeURIComponent(x.replace(/\+/g, " ")));
          this._e.push([k, v]);
        }
      }
    }
    append(k, v, filename) {
      if (v instanceof Blob && (filename !== undefined || !(v instanceof File))) v = new File([v], filename ?? "blob", { type: v.type });
      this._e.push([String(k), v instanceof Blob ? v : String(v)]);
    }
    set(k, v, filename) {
      const at = this._e.findIndex(([n]) => n === String(k));
      this.append(k, v, filename);
      if (at < 0) return;
      const entry = this._e.pop();
      this._e = this._e.filter(([n], i) => n !== String(k) || i === at);
      this._e[at] = entry;
    }
    delete(k) {
      this._e = this._e.filter(([n]) => n !== String(k));
    }
    get(k) {
      return this._e.find(([n]) => n === String(k))?.[1] ?? null;
    }
    getAll(k) {
      return this._e.filter(([n]) => n === String(k)).map(([, v]) => v);
    }
    has(k) {
      return this._e.some(([n]) => n === String(k));
    }
    entries() {
      return this._e.map((e) => [...e])[Symbol.iterator]();
    }
    keys() {
      return this._e.map(([k]) => k)[Symbol.iterator]();
    }
    values() {
      return this._e.map(([, v]) => v)[Symbol.iterator]();
    }
    forEach(fn, self) {
      this._e.forEach(([k, v]) => fn.call(self, v, k, this));
    }
    [Symbol.iterator]() {
      return this.entries();
    }
  }
  class TextEncoder {
    get encoding() {
      return "utf-8";
    }
    encode(s = "") {
      return F.encode(String(s));
    }
    encodeInto(s, target) {
      const bytes = F.encode(String(s)).subarray(0, target.length);
      target.set(bytes);
      return { read: String(s).length, written: bytes.length };
    }
  }
  const bytesOf = (v) =>
    v instanceof Uint8Array ? v : ArrayBuffer.isView(v) ? new Uint8Array(v.buffer, v.byteOffset, v.byteLength) : new Uint8Array(v);
  const concat = (parts) => {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    let at = 0;
    for (const p of parts) {
      out.set(p, at);
      at += p.length;
    }
    return out;
  };
  class TextDecoder {
    constructor(label = "utf-8", options = {}) {
      this.encoding = String(label).toLowerCase().replace(/^utf8$/, "utf-8");
      this.fatal = !!options.fatal;
      this.ignoreBOM = !!options.ignoreBOM;
      this._rest = null;
    }
    decode(input, { stream = false } = {}) {
      let bytes = input === undefined ? new Uint8Array(0) : bytesOf(input);
      if (this._rest) bytes = concat([this._rest, bytes]);
      this._rest = null;
      if (stream) {
        // Keep a character split across chunks for the next call.
        let start = bytes.length - 1;
        while (start >= 0 && start > bytes.length - 4 && (bytes[start] & 0xc0) === 0x80) start--;
        const lead = bytes[start] ?? 0;
        const need = lead >= 0xf0 ? 4 : lead >= 0xe0 ? 3 : lead >= 0xc0 ? 2 : 1;
        if (start >= 0 && bytes.length - start < need) {
          this._rest = bytes.slice(start);
          bytes = bytes.subarray(0, start);
        }
      }
      return F.decode(I.latin1(bytes));
    }
  }

  class DOMException extends Error {
    constructor(message = "", name = "Error") {
      super(message);
      Object.defineProperty(this, "name", { value: name, configurable: true });
      const code = { NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, NetworkError: 19, AbortError: 20, TimeoutError: 23 }[name] ?? 0;
      // Not assigned: a polyfill may have put a getter on the prototype.
      Object.defineProperty(this, "code", { value: code, configurable: true });
    }
  }

  // ------------------------------------------------------------- streams
  const defer = () => {
    const d = {};
    d.promise = new Promise((resolve, reject) => Object.assign(d, { resolve, reject }));
    d.promise.catch(() => {});
    return d;
  };
  class ReadableStream {
    constructor(source = {}, strategy = {}) {
      const s = (this._s = { queue: [], reads: [], state: "open", error: undefined, reader: null, closed: defer(), source, pulling: false, started: false });
      const highWater = strategy.highWaterMark ?? 1;
      s.controller = {
        get desiredSize() {
          return s.state === "errored" ? null : s.state === "closed" ? 0 : highWater - s.queue.length;
        },
        enqueue(chunk) {
          if (s.state !== "open" || s.closing) throw new TypeError("The stream is closed");
          const read = s.reads.shift();
          if (read) read.resolve({ value: chunk, done: false });
          else s.queue.push(chunk);
        },
        close() {
          if (s.state !== "open" || s.closing) throw new TypeError("The stream is closed");
          s.closing = true;
          if (!s.queue.length) finish(s);
        },
        error(e) {
          fail(s, e);
        },
      };
      Promise.resolve(source.start?.(s.controller)).then(
        () => {
          s.started = true;
          pull(s);
        },
        (e) => fail(s, e),
      );
    }
    static from(iterable) {
      const it = iterable[Symbol.asyncIterator]?.() ?? iterable[Symbol.iterator]();
      return new ReadableStream({
        async pull(c) {
          const { value, done } = await it.next();
          if (done) c.close();
          else c.enqueue(await value);
        },
      });
    }
    get locked() {
      return this._s.reader !== null;
    }
    getReader() {
      return new ReadableStreamDefaultReader(this);
    }
    cancel(reason) {
      const s = this._s;
      if (s.state !== "open") return Promise.resolve();
      s.queue.length = 0;
      finish(s);
      return Promise.resolve(s.source.cancel?.(reason)).then(() => undefined);
    }
    tee() {
      const reader = this.getReader();
      // The branches still being read: a cancelled one gets nothing more.
      const open = new Set();
      const reasons = [];
      const cancelled = defer();
      let reading = null;
      // Both branches may ask at once; one read serves them both.
      const pump = () =>
        (reading ??= reader.read().then(
          ({ value, done }) => {
            reading = null;
            for (const branch of open) done ? branch.close() : branch.enqueue(value);
            if (done) {
              open.clear();
              cancelled.resolve();
            }
          },
          (e) => {
            for (const branch of open) branch.error(e);
            open.clear();
            cancelled.resolve();
          },
        ));
      return [0, 1].map((i) => {
        let controller;
        return new ReadableStream({
          start(c) {
            controller = c;
            open.add(c);
          },
          pull: pump,
          cancel(reason) {
            reasons[i] = reason;
            // The source stops once nobody reads either branch.
            if (open.delete(controller) && !open.size) reader.cancel(reasons).then(cancelled.resolve, cancelled.reject);
            return cancelled.promise;
          },
        });
      });
    }
    pipeThrough({ readable, writable }, options) {
      this.pipeTo(writable, options).catch(() => {});
      return readable;
    }
    async pipeTo(target, { preventClose = false } = {}) {
      const reader = this.getReader();
      const writer = target.getWriter();
      try {
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          await writer.write(value);
        }
        if (!preventClose) await writer.close();
      } catch (e) {
        await writer.abort(e);
        throw e;
      } finally {
        reader.releaseLock();
        writer.releaseLock();
      }
    }
    async *[Symbol.asyncIterator]() {
      const reader = this.getReader();
      try {
        for (;;) {
          const { value, done } = await reader.read();
          if (done) return;
          yield value;
        }
      } finally {
        reader.releaseLock();
      }
    }
    values() {
      return this[Symbol.asyncIterator]();
    }
  }
  function finish(s) {
    s.state = "closed";
    for (const r of s.reads.splice(0)) r.resolve({ value: undefined, done: true });
    s.closed.resolve();
  }
  function fail(s, e) {
    if (s.state !== "open") return;
    s.state = "errored";
    s.error = e;
    s.queue.length = 0;
    for (const r of s.reads.splice(0)) r.reject(e);
    s.closed.reject(e);
  }
  function pull(s) {
    if (!s.started || s.pulling || s.closing || s.state !== "open" || !s.source.pull) return;
    if (!s.reads.length && s.controller.desiredSize <= 0) return;
    s.pulling = true;
    Promise.resolve()
      .then(() => s.source.pull(s.controller))
      .then(
        () => {
          s.pulling = false;
          if (s.reads.length) pull(s);
        },
        (e) => fail(s, e),
      );
  }
  class ReadableStreamDefaultReader {
    constructor(stream) {
      if (stream.locked) throw new TypeError("The stream is locked to a reader");
      this._s = stream._s;
      this._s.reader = this;
    }
    get closed() {
      return this._s.closed.promise;
    }
    read() {
      const s = this._s;
      if (!s) return Promise.reject(new TypeError("The reader was released"));
      if (s.queue.length) {
        const value = s.queue.shift();
        if (s.closing && !s.queue.length) finish(s);
        else pull(s);
        return Promise.resolve({ value, done: false });
      }
      if (s.state === "closed") return Promise.resolve({ value: undefined, done: true });
      if (s.state === "errored") return Promise.reject(s.error);
      const read = defer();
      s.reads.push(read);
      pull(s);
      return read.promise;
    }
    cancel(reason) {
      return ReadableStream.prototype.cancel.call({ _s: this._s }, reason);
    }
    releaseLock() {
      if (!this._s) return;
      // A read left waiting would take a chunk meant for the next reader.
      for (const r of this._s.reads.splice(0)) r.reject(new TypeError("The reader was released"));
      this._s.reader = null;
      this._s = null;
    }
  }
  class WritableStream {
    constructor(sink = {}) {
      this._sink = sink;
      this._writer = null;
      this._closed = defer();
      this._controller = { error: (e) => this._fail(e), signal: new AbortSignal() };
      this._tail = Promise.resolve(sink.start?.(this._controller));
    }
    _fail(e) {
      this._error = { e };
      this._closed.reject(e);
    }
    _run(fn) {
      const next = this._tail.then(() => {
        if (this._error) throw this._error.e;
        return fn?.();
      });
      this._tail = next.catch((e) => this._error ?? this._fail(e));
      return next.then(() => undefined);
    }
    get locked() {
      return this._writer !== null;
    }
    getWriter() {
      if (this._writer) throw new TypeError("The stream is locked to a writer");
      const stream = this;
      return (this._writer = {
        ready: Promise.resolve(),
        desiredSize: 1,
        closed: stream._closed.promise,
        write: (chunk) => stream._run(() => stream._sink.write?.(chunk, stream._controller)),
        close: () => stream.close(),
        abort: (e) => stream.abort(e),
        releaseLock: () => (stream._writer = null),
      });
    }
    close() {
      return this._run(() => this._sink.close?.()).then(() => this._closed.resolve());
    }
    abort(e) {
      if (!this._error) this._fail(e);
      return Promise.resolve(this._sink.abort?.(e)).then(() => undefined);
    }
  }
  class TransformStream {
    constructor(t = {}) {
      let out;
      this.readable = new ReadableStream({ start: (c) => void (out = c) });
      const c = {
        enqueue: (v) => out.enqueue(v),
        error: (e) => out.error(e),
        terminate: () => out.close(),
        get desiredSize() {
          return out.desiredSize;
        },
      };
      this.writable = new WritableStream({
        start: () => t.start?.(c),
        write: (chunk) => (t.transform ? t.transform(chunk, c) : c.enqueue(chunk)),
        close: async () => {
          await t.flush?.(c);
          out.close();
        },
        abort: (e) => out.error(e),
      });
    }
  }
  class TextDecoderStream extends TransformStream {
    constructor(label, options) {
      const d = new TextDecoder(label, options);
      const push = (text, c) => text && c.enqueue(text);
      super({ transform: (b, c) => push(d.decode(b, { stream: true }), c), flush: (c) => push(d.decode(), c) });
    }
  }
  class TextEncoderStream extends TransformStream {
    constructor() {
      super({ transform: (text, c) => c.enqueue(F.encode(String(text))) });
    }
  }

  // --------------------------------------------------- messages and blobs
  class MessagePort extends EventTarget {
    postMessage(data) {
      const to = this._other;
      setTimeout(() => {
        if (to._closed) return;
        const e = new Event("message");
        e.data = data;
        to.dispatchEvent(e);
      }, 0);
    }
    start() {}
    close() {
      this._closed = true;
    }
  }
  class MessageChannel {
    constructor() {
      this.port1 = new MessagePort();
      this.port2 = new MessagePort();
      this.port1._other = this.port2;
      this.port2._other = this.port1;
    }
  }
  class Blob {
    constructor(parts = [], { type = "" } = {}) {
      this._b = concat(parts.map((p) => (p instanceof Blob ? p._b : typeof p === "object" ? bytesOf(p) : F.encode(String(p)))));
      this.type = String(type).toLowerCase();
    }
    get size() {
      return this._b.length;
    }
    slice(a, b, type) {
      return new Blob([this._b.slice(a, b)], { type });
    }
    async text() {
      return F.decode(I.latin1(this._b));
    }
    async arrayBuffer() {
      return this._b.slice().buffer;
    }
    stream() {
      return ReadableStream.from([this._b]);
    }
  }
  class File extends Blob {
    constructor(parts, name, options = {}) {
      super(parts, options);
      this.name = String(name);
      this.lastModified = options.lastModified ?? Date.now();
    }
  }

  // ------------------------------------------------------- Web Animations
  // Nothing is painted while scripts run, so an animation only waits (in
  // virtual time) and then leaves its last keyframe on the element.
  const NOT_STYLES = new Set(["offset", "easing", "composite", "computedOffset"]);
  function lastKeyframe(frames, reversed) {
    const out = {};
    if (Array.isArray(frames)) {
      for (const frame of reversed ? [...frames].reverse() : frames) Object.assign(out, frame);
    } else {
      for (const [k, v] of Object.entries(frames ?? {})) out[k] = Array.isArray(v) ? v[reversed ? 0 : v.length - 1] : v;
    }
    return Object.entries(out).filter(([k, v]) => !NOT_STYLES.has(k) && v != null);
  }
  class Animation extends EventTarget {
    constructor(target, frames, options) {
      super();
      const o = typeof options === "number" ? { duration: options } : (options ?? {});
      const count = o.iterations ?? 1;
      const reversed = o.direction === "reverse" || (o.direction === "alternate" && count % 2 === 0);
      this._target = target;
      this._last = lastKeyframe(frames, reversed);
      this._keep = o.fill === "forwards" || o.fill === "both";
      this._total = (o.delay ?? 0) + (Number(o.duration) || 0) * count + (o.endDelay ?? 0);
      this.id = o.id ?? "";
      this.playbackRate = 1;
      this.playState = "idle";
      this.onfinish = this.oncancel = null;
      this.startTime = null;
      this.ready = Promise.resolve(this);
      this.effect = { target, getTiming: () => o, getComputedTiming: () => ({ ...o, endTime: this._total, progress: this.playState === "finished" ? 1 : 0 }), getKeyframes: () => frames, updateTiming() {} };
      this._done = defer();
      this.play();
    }
    get finished() {
      return this._done.promise;
    }
    get currentTime() {
      return this.playState === "finished" ? this._total : this.startTime === null ? 0 : performance.now() - this.startTime;
    }
    set currentTime(_) {}
    play() {
      if (this.playState === "running") return;
      if (this.playState === "finished") this._done = defer();
      this.playState = "running";
      this.startTime = performance.now();
      if (Number.isFinite(this._total)) this._timer = setTimeout(() => this.finish(), this._total);
    }
    pause() {
      clearTimeout(this._timer);
      this.playState = "paused";
    }
    finish() {
      if (this.playState === "finished") return;
      clearTimeout(this._timer);
      this.playState = "finished";
      if (this._keep) this.commitStyles();
      this._done.resolve(this);
      this.dispatchEvent(new Event("finish"));
    }
    cancel() {
      if (this.playState === "idle") return;
      clearTimeout(this._timer);
      const running = this.playState !== "finished";
      this.playState = "idle";
      if (running) {
        this._done.reject(new DOMException("The animation was cancelled", "AbortError"));
        this.dispatchEvent(new Event("cancel"));
      }
    }
    reverse() {}
    persist() {}
    updatePlaybackRate(rate) {
      this.playbackRate = rate;
    }
    commitStyles() {
      for (const [k, v] of this._last) this._target.style[k] = v;
    }
  }

  // -------------------------------------------------------------- events
  // Events that only carry a few more fields.
  function eventClass(Base, fields) {
    return class extends Base {
      constructor(type, init = {}) {
        super(type, init);
        for (const [k, fallback] of Object.entries(fields)) this[k] = init?.[k] ?? fallback;
      }
    };
  }
  const ErrorEvent = eventClass(Event, { message: "", filename: "", lineno: 0, colno: 0, error: null });
  const PromiseRejectionEvent = eventClass(Event, { promise: null, reason: undefined });
  const MessageEvent = eventClass(Event, { data: null, origin: "", lastEventId: "", source: null, ports: [] });
  const ProgressEvent = eventClass(Event, { lengthComputable: false, loaded: 0, total: 0 });
  const PopStateEvent = eventClass(Event, { state: null });
  const HashChangeEvent = eventClass(Event, { oldURL: "", newURL: "" });
  const PageTransitionEvent = eventClass(Event, { persisted: false });
  const StorageEvent = eventClass(Event, { key: null, oldValue: null, newValue: null, url: "", storageArea: null });
  const TransitionEvent = eventClass(Event, { propertyName: "", elapsedTime: 0, pseudoElement: "" });
  const AnimationEvent = eventClass(Event, { animationName: "", elapsedTime: 0, pseudoElement: "" });
  const SubmitEvent = eventClass(Event, { submitter: null });
  const WheelEvent = eventClass(MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
  const DragEvent = eventClass(MouseEvent, { dataTransfer: null });
  const ClipboardEvent = eventClass(Event, { clipboardData: null });
  const CloseEvent = eventClass(Event, { wasClean: false, code: 0, reason: "" });
  const CompositionEvent = eventClass(UIEvent, { data: "" });

  // --------------------------------------------------------- DOM classes
  // Only their names and `instanceof` matter here: lists are arrays, and
  // class lists, styles and attributes are plain objects.
  const nameOnly = (is) =>
    class {
      static [Symbol.hasInstance](value) {
        return !!is?.(value);
      }
    };
  const isList = (value) => Array.isArray(value) && typeof value.item === "function";
  const NodeList = nameOnly(isList);
  const HTMLCollection = nameOnly(isList);
  for (const C of [NodeList, HTMLCollection]) {
    C.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator];
    C.prototype.item = function (i) {
      return this[i] ?? null;
    };
  }
  for (const k of ["forEach", "keys", "values", "entries"]) NodeList.prototype[k] = Array.prototype[k];
  const NamedNodeMap = nameOnly();
  const DOMTokenList = nameOnly();
  const DOMStringMap = nameOnly();
  const CSSStyleDeclaration = nameOnly();
  const Selection = nameOnly();
  const SVGAnimatedString = nameOnly();
  const Attr = nameOnly((value) => value?.nodeType === 2);
  const HTMLUnknownElement = nameOnly();
  const ShadowRoot = nameOnly();
  const HEADINGS = /^h[1-6]$/;
  const TAGS = {
    HTMLAreaElement: "area", HTMLBRElement: "br", HTMLDetailsElement: "details", HTMLDialogElement: "dialog", HTMLEmbedElement: "embed",
    HTMLFieldSetElement: "fieldset", HTMLHeadingElement: HEADINGS, HTMLHRElement: "hr", HTMLLabelElement: "label", HTMLLIElement: "li",
    HTMLObjectElement: "object", HTMLOListElement: "ol", HTMLOptGroupElement: "optgroup", HTMLParagraphElement: "p", HTMLPictureElement: "picture",
    HTMLPreElement: "pre", HTMLProgressElement: "progress", HTMLQuoteElement: /^(blockquote|q)$/, HTMLSlotElement: "slot", HTMLSourceElement: "source",
    HTMLTableElement: "table", HTMLTableCellElement: /^t[dh]$/, HTMLTableRowElement: "tr", HTMLTableSectionElement: /^t(head|body|foot)$/,
    HTMLTitleElement: "title", HTMLTrackElement: "track", HTMLUListElement: "ul",
  };
  const byTag = Object.fromEntries(
    Object.entries(TAGS).map(([name, tag]) => {
      const is = (el) => el instanceof HTMLElement && (typeof tag === "string" ? el.localName === tag : tag.test(el.localName));
      return [name, class extends HTMLElement { static [Symbol.hasInstance](value) { return is(value); } }];
    }),
  );
  const Navigator = nameOnly((value) => value === navigator);
  const Location = nameOnly((value) => value === I.location);
  const Screen = nameOnly((value) => value === screen);
  const Performance = nameOnly((value) => value === performance);
  const IntersectionObserverEntry = nameOnly();
  Object.assign(IntersectionObserverEntry.prototype, { isIntersecting: false, intersectionRatio: 0 });
  // Remembers its ends. Text has no position while scripts run.
  class Range {
    constructor() {
      this.startContainer = this.endContainer = document;
      this.startOffset = this.endOffset = 0;
    }
    get collapsed() {
      return this.startContainer === this.endContainer && this.startOffset === this.endOffset;
    }
    get commonAncestorContainer() {
      let node = this.startContainer;
      while (node && !node.contains(this.endContainer)) node = node.parentNode;
      return node ?? document;
    }
    setStart(node, offset) {
      this.startContainer = node;
      this.startOffset = offset;
    }
    setEnd(node, offset) {
      this.endContainer = node;
      this.endOffset = offset;
    }
    selectNodeContents(node) {
      this.setStart(node, 0);
      this.setEnd(node, node.childNodes.length);
    }
    selectNode(node) {
      this.selectNodeContents(node);
    }
    collapse(toStart = false) {
      if (toStart) this.setEnd(this.startContainer, this.startOffset);
      else this.setStart(this.endContainer, this.endOffset);
    }
    cloneRange() {
      return Object.assign(new Range(), this);
    }
    detach() {}
    createContextualFragment(html) {
      const holder = document.createElement("div");
      holder.innerHTML = html;
      const fragment = document.createDocumentFragment();
      for (const child of holder.childNodes) fragment.appendChild(child);
      return fragment;
    }
    getBoundingClientRect() {
      return new DOMRect();
    }
    getClientRects() {
      return [];
    }
    toString() {
      return this.startContainer === this.endContainer ? this.startContainer.textContent : "";
    }
  }
  class DocumentType extends Node {
    get nodeType() {
      return 10;
    }
    get nodeName() {
      return "html";
    }
    get parentNode() {
      return document;
    }
  }
  const doctype = Object.assign(Object.create(DocumentType.prototype), { name: "html", publicId: "", systemId: "" });

  // ------------------------------------------------------------- walking
  const NodeFilter = {
    FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xffffffff, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4,
    SHOW_CDATA_SECTION: 8, SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024,
  };
  class TreeWalker {
    constructor(root, whatToShow = 0xffffffff, filter = null) {
      if (!(root instanceof Node)) throw new TypeError("The root is not a Node");
      this.root = this.currentNode = root;
      this.whatToShow = whatToShow >>> 0;
      this.filter = filter;
    }
    _test(node) {
      if (!((this.whatToShow >>> (node.nodeType - 1)) & 1)) return 3;
      if (!this.filter) return 1;
      return typeof this.filter === "function" ? this.filter(node) : this.filter.acceptNode(node);
    }
    nextNode() {
      let node = this.currentNode;
      let result = 1;
      for (;;) {
        let next = result === 2 ? null : node.firstChild;
        for (let up = node; !next && up && up !== this.root; up = up.parentNode) next = up.nextSibling;
        if (!next) return null;
        node = next;
        result = this._test(node);
        if (result === 1) return (this.currentNode = node);
      }
    }
    previousNode() {
      let node = this.currentNode;
      while (node && node !== this.root) {
        let before = node.previousSibling;
        while (before) {
          node = before;
          let result = this._test(node);
          while (result !== 2 && node.lastChild) {
            node = node.lastChild;
            result = this._test(node);
          }
          if (result === 1) return (this.currentNode = node);
          before = node.previousSibling;
        }
        node = node.parentNode;
        if (node && this._test(node) === 1) return (this.currentNode = node);
      }
      return null;
    }
    parentNode() {
      let node = this.currentNode;
      while (node && node !== this.root) {
        node = node.parentNode;
        if (node && this._test(node) === 1) return (this.currentNode = node);
      }
      return null;
    }
    // The first accepted node from `node` on, in direction `along`, looking
    // inside skipped ones, without leaving `top`.
    _find(node, top, along, into) {
      while (node) {
        const result = this._test(node);
        if (result === 1) return (this.currentNode = node);
        let next = result === 3 ? node[into] : null;
        for (let up = node; !next && up && up !== top; up = up.parentNode) next = up[along];
        if (next === top) return null;
        node = next;
      }
      return null;
    }
    firstChild() {
      return this._find(this.currentNode.firstChild, this.currentNode, "nextSibling", "firstChild");
    }
    lastChild() {
      return this._find(this.currentNode.lastChild, this.currentNode, "previousSibling", "lastChild");
    }
    nextSibling() {
      const at = this.currentNode;
      return at === this.root ? null : this._find(at.nextSibling, at.parentNode, "nextSibling", "firstChild");
    }
    previousSibling() {
      const at = this.currentNode;
      return at === this.root ? null : this._find(at.previousSibling, at.parentNode, "previousSibling", "lastChild");
    }
  }
  class NodeIterator {
    constructor(root, whatToShow, filter) {
      this._walker = new TreeWalker(root, whatToShow, filter);
      this.root = this.referenceNode = root;
      this.pointerBeforeReferenceNode = true;
    }
    _go(forward) {
      const walker = this._walker;
      // Turning around returns the same node again.
      if (this.pointerBeforeReferenceNode === forward) {
        this.pointerBeforeReferenceNode = !forward;
        walker.currentNode = this.referenceNode;
        if (walker._test(this.referenceNode) === 1) return this.referenceNode;
      }
      const node = forward ? walker.nextNode() : walker.previousNode();
      if (node) this.referenceNode = node;
      return node;
    }
    nextNode() {
      return this._go(true);
    }
    previousNode() {
      return this._go(false);
    }
    detach() {}
  }

  class DOMParser {
    parseFromString(text, type = "text/html") {
      const source = String(text);
      if (/html/.test(type)) {
        const head = /<head(?:\s[^>]*)?>([^]*?)<\/head>/i.exec(source);
        const rest = head ? source.slice(head.index + head[0].length) : source;
        return I.detachedDocument(head?.[1] ?? "", rest.replace(/<!doctype[^>]*>/i, ""));
      }
      const doc = I.detachedDocument("", "");
      const holder = document.createElement("div");
      holder.innerHTML = source.replace(/^\s*<\?xml[^>]*\?>/, "");
      doc.replaceChildren(...holder.childNodes);
      return doc;
    }
  }
  class XMLSerializer {
    serializeToString(node) {
      return node.outerHTML ?? node.documentElement?.outerHTML ?? node.textContent ?? "";
    }
  }

  // -------------------------------------------------------- style sheets
  class CSSRule {
    constructor(cssText, sheet) {
      this.cssText = cssText;
      this.parentStyleSheet = sheet;
      this.type = cssText.startsWith("@") ? 0 : 1;
      this.selectorText = cssText.startsWith("@") ? undefined : cssText.slice(0, cssText.indexOf("{")).trim();
    }
  }
  // The rules at the top level of a style sheet.
  function splitRules(css) {
    const rules = [];
    let depth = 0;
    let start = 0;
    for (const { 0: c, index } of css.matchAll(/\/\*[^]*?\*\/|"[^"]*"|'[^']*'|[{};]/g)) {
      if (c === "{") depth++;
      else if (c === "}") depth = Math.max(0, depth - 1);
      else if (c !== ";") continue;
      if (depth || (c === "{")) continue;
      const rule = css.slice(start, index + 1).trim();
      if (rule.length > 1) rules.push(rule);
      start = index + 1;
    }
    return rules;
  }
  class StyleSheet {}
  // The sheet of a `<style>` writes its rules into the element, where the
  // renderer finds them; libraries add thousands this way.
  class CSSStyleSheet extends StyleSheet {
    constructor(options, owner = null) {
      super();
      this.ownerNode = owner;
      this.media = options?.media ?? "";
      this.disabled = false;
      this.href = null;
      this.type = "text/css";
      this._read(owner?.textContent ?? "");
    }
    _read(css) {
      this.cssRules = I.nodeList(splitRules(css).map((rule) => new CSSRule(rule, this)));
      this._nodes = null;
    }
    // One text node per rule, so that adding a rule does not copy the rest.
    _split() {
      if (this._nodes || !this.ownerNode) return;
      this._nodes = this.cssRules.map((rule) => document.createTextNode(rule.cssText + "\n"));
      this.ownerNode.replaceChildren(...this._nodes);
    }
    get rules() {
      return this.cssRules;
    }
    insertRule(rule, index = 0) {
      const at = Number(index);
      if (!(at >= 0 && at <= this.cssRules.length)) throw new DOMException("The index is too large", "IndexSizeError");
      this._split();
      const text = String(rule);
      this.cssRules.splice(at, 0, new CSSRule(text, this));
      if (this._nodes) {
        const node = document.createTextNode(text + "\n");
        this.ownerNode.insertBefore(node, this._nodes[at] ?? null);
        this._nodes.splice(at, 0, node);
      }
      return at;
    }
    deleteRule(index) {
      if (!(index >= 0 && index < this.cssRules.length)) throw new DOMException("The index is too large", "IndexSizeError");
      this._split();
      this.cssRules.splice(index, 1);
      this._nodes?.splice(index, 1)[0].remove();
    }
    addRule(selector, style, index = this.cssRules.length) {
      this.insertRule(`${selector}{${style}}`, index);
      return -1;
    }
    replaceSync(css) {
      if (this.ownerNode) throw new DOMException("Only constructed style sheets can be replaced", "NotAllowedError");
      this._read(String(css));
    }
    replace(css) {
      this.replaceSync(css);
      return Promise.resolve(this);
    }
  }
  const StyleSheetList = nameOnly(isList);

  // -------------------------------------------------------------- canvas
  // Accepts everything and draws nothing, which is enough for the page
  // around the picture to work.
  class CanvasRenderingContext2D {
    constructor(canvas) {
      Object.assign(this, {
        canvas, fillStyle: "#000000", strokeStyle: "#000000", font: "10px sans-serif", textAlign: "start", textBaseline: "alphabetic", lineWidth: 1,
        globalAlpha: 1, globalCompositeOperation: "source-over", imageSmoothingEnabled: true, shadowBlur: 0, shadowColor: "rgba(0, 0, 0, 0)", filter: "none",
      });
    }
    measureText(text) {
      const size = parseFloat(/([\d.]+)px/.exec(this.font)?.[1] ?? "10");
      const width = String(text).length * size * 0.5;
      return { width, actualBoundingBoxLeft: 0, actualBoundingBoxRight: width, actualBoundingBoxAscent: size * 0.75, actualBoundingBoxDescent: size * 0.25, fontBoundingBoxAscent: size * 0.9, fontBoundingBoxDescent: size * 0.25 };
    }
    createImageData(width, height) {
      const [w, h] = typeof width === "object" ? [width.width, width.height] : [Math.abs(width), Math.abs(height)];
      return { width: w, height: h, colorSpace: "srgb", data: new Uint8ClampedArray(w * h * 4) };
    }
    getImageData(_x, _y, width, height) {
      return this.createImageData(width, height);
    }
    createLinearGradient() {
      return { addColorStop() {} };
    }
    createPattern() {
      return { setTransform() {} };
    }
    getLineDash() {
      return [];
    }
    isPointInPath() {
      return false;
    }
    getContextAttributes() {
      return { alpha: true };
    }
  }
  const drawing = CanvasRenderingContext2D.prototype;
  drawing.createRadialGradient = drawing.createConicGradient = drawing.createLinearGradient;
  drawing.isPointInStroke = drawing.isPointInPath;
  class Path2D {}
  const pathMethods = "arc arcTo bezierCurveTo closePath ellipse lineTo moveTo quadraticCurveTo rect roundRect";
  for (const k of (pathMethods + " addPath").split(" ")) Path2D.prototype[k] = function () {};
  for (const k of (pathMethods + " beginPath clearRect clip drawImage fill fillRect fillText putImageData reset resetTransform restore rotate save scale setLineDash setTransform stroke strokeRect strokeText transform translate").split(" ")) {
    drawing[k] = function () {};
  }

  // Fonts are loaded when the page is drawn, after its scripts.
  const fonts = Object.assign(new EventTarget(), {
    status: "loaded",
    size: 0,
    check: () => true,
    load: () => Promise.resolve([]),
    add: () => fonts,
    delete: () => false,
    has: () => false,
    clear() {},
    forEach() {},
    [Symbol.iterator]: () => [][Symbol.iterator](),
  });
  fonts.ready = Promise.resolve(fonts);

  // ----------------------------------------------------- custom elements
  // Until a page defines one, none of this costs anything: `watch` then
  // replaces the native functions that move nodes around.
  const definitions = new Map(); // by tag name
  const classes = new Map(); // the same, by class
  const waiting = new Map(); // `whenDefined` promises
  const upgraded = new Map(); // definition by element handle
  let upgrading = null;
  let selector = "";

  function makeCustom(made, C) {
    const definition = classes.get(C);
    if (!definition) throw new TypeError("Illegal constructor");
    if (upgrading) {
      const el = upgrading;
      upgrading = null;
      return el;
    }
    const h = F.create(definition.name);
    Object.defineProperty(made, "__h", { value: h });
    I.wrappers.set(h, made);
    upgraded.set(h, definition);
    return made;
  }
  function react(el, hook, ...args) {
    try {
      el[hook]?.(...args);
    } catch (e) {
      I.reportError(e);
    }
  }
  function upgrade(h) {
    const definition = definitions.get(F.tag(h));
    if (!definition || upgraded.has(h)) return;
    upgraded.set(h, definition);
    const el = I.wrap(h);
    Object.setPrototypeOf(el, definition.C.prototype);
    upgrading = el;
    try {
      new definition.C();
    } catch (e) {
      I.reportError(e);
    } finally {
      upgrading = null;
    }
    for (const name of definition.observed) {
      const value = F.attr(h, name) ?? null;
      if (value !== null) react(el, "attributeChangedCallback", name, null, value, null);
    }
  }
  const isLive = (h) => {
    const page = F.document();
    while (h && h !== page) h = F.parent(h);
    return h === page;
  };
  // Custom elements at and below `h`, in document order.
  function customIn(h) {
    if (F.kind(h) !== 1) return [];
    const found = F.near(h, 0) ? F.query(h, selector, false) : [];
    return definitions.has(F.tag(h)) ? [h, ...found] : found;
  }
  function arrived(handles) {
    for (const h of handles) {
      upgrade(h);
      if (isLive(h)) react(I.wrap(h), "connectedCallback");
    }
  }
  function left(handles) {
    for (const h of handles) if (upgraded.has(h)) react(I.wrap(h), "disconnectedCallback");
  }
  function watch() {
    const { insert, detach, setInnerHTML, setText, setAttr, removeAttr } = F;
    const below = (h) => (F.near(h, 0) && isLive(h) ? F.query(h, selector, false) : []);
    F.insert = (parent, child, before) => {
      const custom = customIn(child);
      const moved = custom.length && isLive(child) ? custom : [];
      const done = insert(parent, child, before);
      if (done && custom.length) {
        left(moved);
        if (isLive(parent)) arrived(custom);
      }
      return done;
    };
    F.detach = (h) => {
      const custom = customIn(h);
      const gone = custom.length && isLive(h) ? custom : [];
      detach(h);
      left(gone);
    };
    F.setInnerHTML = (h, html) => {
      const gone = below(h);
      setInnerHTML(h, html);
      left(gone);
      arrived(below(h));
    };
    F.setText = (h, text) => {
      const gone = below(h);
      setText(h, text);
      left(gone);
    };
    const observed = (h, name) => upgraded.get(h)?.observed.includes(name);
    F.setAttr = (h, name, value) => {
      if (!observed(h, name)) return setAttr(h, name, value);
      const old = F.attr(h, name) ?? null;
      setAttr(h, name, value);
      react(I.wrap(h), "attributeChangedCallback", name, old, value, null);
    };
    F.removeAttr = (h, name) => {
      const old = observed(h, name) ? (F.attr(h, name) ?? null) : null;
      removeAttr(h, name);
      if (old !== null) react(I.wrap(h), "attributeChangedCallback", name, old, null, null);
    };
    const { createElement } = I.Document.prototype;
    I.Document.prototype.createElement = function (tag) {
      const el = createElement.call(this, tag);
      upgrade(el.__h);
      return el;
    };
  }
  const elements = {
    define(name, C) {
      if (!/^[a-z][a-z0-9_]*-[a-z0-9_-]*$/.test(name)) throw new DOMException(`"${name}" is not a valid custom element name`, "SyntaxError");
      if (definitions.has(name) || classes.has(C)) throw new DOMException(`"${name}" or its class was defined before`, "NotSupportedError");
      if (typeof C !== "function") throw new TypeError("The second argument is not a class");
      const definition = { name, C, observed: [...(C.observedAttributes ?? [])].map(String) };
      if (!definitions.size) watch();
      definitions.set(name, definition);
      classes.set(C, definition);
      selector = [...definitions.keys()].join(",");
      arrived(F.query(F.document(), name, false));
      waiting.get(name)?.resolve(C);
      waiting.delete(name);
    },
    get: (name) => definitions.get(name)?.C,
    getName: (C) => classes.get(C)?.name ?? null,
    whenDefined(name) {
      const C = elements.get(name);
      if (C) return Promise.resolve(C);
      if (!waiting.has(name)) waiting.set(name, defer());
      return waiting.get(name).promise;
    },
    upgrade(root) {
      if (definitions.size) for (const h of customIn(root.__h)) upgrade(h);
    },
  };

  I.provide("webapis", {
    makeCustom, elements, fonts,
    ErrorEvent, PromiseRejectionEvent, MessageEvent, ProgressEvent, PopStateEvent, HashChangeEvent, PageTransitionEvent, StorageEvent,
    TransitionEvent, AnimationEvent, SubmitEvent, WheelEvent, DragEvent, ClipboardEvent, CloseEvent, CompositionEvent,
    NodeList, HTMLCollection, NamedNodeMap, DOMTokenList, DOMStringMap, Attr, DocumentType, ShadowRoot, Range, Selection, HTMLUnknownElement,
    NodeFilter, TreeWalker, NodeIterator, DOMParser, XMLSerializer, doctype,
    CSSStyleDeclaration, StyleSheet, CSSStyleSheet, StyleSheetList, CSSRule, SVGAnimatedString, Path2D, CanvasRenderingContext2D,
    ...byTag, Navigator, Location, Screen, Performance, IntersectionObserverEntry,
    canvas2d: (canvas) => new CanvasRenderingContext2D(canvas),
    AbortController, AbortSignal, FormData, TextEncoder, TextDecoder, DOMException,
    ReadableStream, WritableStream, TransformStream, TextDecoderStream, TextEncoderStream,
    MessageChannel, MessagePort, Blob, File, Animation,
    bytesOf, concat, toBytes: (blob) => blob._b, blobAt: () => null,
  });
});
