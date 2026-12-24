// Web APIs many pages never touch: AbortController, FormData, text codecs,
// streams, MessageChannel, Blob and Web Animations. Loaded the first time a
// page uses one.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { EventTarget, Event, F } = I;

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
    append(k, v) {
      this._e.push([String(k), String(v)]);
    }
    set(k, v) {
      this.delete(k);
      this.append(k, v);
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
      return F.decode(Array.from(bytes));
    }
  }

  class DOMException extends Error {
    constructor(message = "", name = "Error") {
      super(message);
      Object.defineProperty(this, "name", { value: name, configurable: true });
      this.code = { NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11, SyntaxError: 12, NetworkError: 19, AbortError: 20, TimeoutError: 23 }[name] ?? 0;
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
      return F.decode(Array.from(this._b));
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

  I.provide("webapis", {
    AbortController, AbortSignal, FormData, TextEncoder, TextDecoder, DOMException,
    ReadableStream, WritableStream, TransformStream, TextDecoderStream, TextEncoderStream,
    MessageChannel, MessagePort, Blob, File, Animation,
  });
});
