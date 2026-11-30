// Small Web APIs most pages never touch: AbortController, FormData,
// TextEncoder and TextDecoder. Loaded the first time a page reads one.
__feathr_withInternals((I) => {
  "use strict";
  const { EventTarget, Event } = I;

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
    static timeout() {
      return new AbortSignal();
    }
  }
  class AbortController {
    constructor() {
      this.signal = new AbortSignal();
    }
    abort(reason) {
      if (this.signal.aborted) return;
      this.signal.aborted = true;
      this.signal.reason = reason ?? new Error("AbortError");
      this.signal.dispatchEvent(new Event("abort"));
    }
  }
  class FormData {
    constructor(form) {
      this._e = [];
      if (form) {
        for (const pair of I.automation().formFields(form, null).split("&")) {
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
      const bin = unescape(encodeURIComponent(String(s)));
      const out = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
      return out;
    }
  }
  class TextDecoder {
    get encoding() {
      return "utf-8";
    }
    decode(bytes) {
      if (!bytes) return "";
      const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes.buffer ?? bytes);
      let bin = "";
      for (let i = 0; i < view.length; i++) bin += String.fromCharCode(view[i]);
      try {
        return decodeURIComponent(escape(bin));
      } catch {
        return bin;
      }
    }
  }

  I.provide("webapis", { AbortController, AbortSignal, FormData, TextEncoder, TextDecoder });
});
