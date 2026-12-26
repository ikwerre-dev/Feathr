// Everything a page uses to talk to servers: fetch, XMLHttpRequest,
// WebSocket and EventSource. Loaded the first time a page uses one.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, EventTarget, Event, location, latin1 } = I;
  const web = () => I.chunk("webapis");

  // -------------------------------------------------------------- headers
  const TOKEN = /^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/;
  const nameOf = (name) => {
    const text = String(name);
    if (!TOKEN.test(text)) throw new TypeError(`"${text}" is not a valid header name`);
    return text.toLowerCase();
  };
  const valueOf = (value) => {
    const text = String(value).replace(/^[\t\r\n ]+|[\t\r\n ]+$/g, "");
    if (/[\0\r\n]/.test(text)) throw new TypeError("A header value contains a line break");
    return text;
  };
  class Headers {
    constructor(init) {
      this._h = new Map();
      if (init == null) return;
      if (typeof init !== "object") throw new TypeError("Headers need an object or a list of pairs");
      for (const [k, v] of init[Symbol.iterator] ? init : Object.entries(init)) this.append(k, v);
    }
    append(k, v) {
      const name = nameOf(k);
      const old = this._h.get(name);
      this._h.set(name, old === undefined ? valueOf(v) : `${old}, ${valueOf(v)}`);
    }
    delete(k) {
      this._h.delete(nameOf(k));
    }
    get(k) {
      return this._h.get(nameOf(k)) ?? null;
    }
    getSetCookie() {
      return [];
    }
    has(k) {
      return this._h.has(nameOf(k));
    }
    set(k, v) {
      this._h.set(nameOf(k), valueOf(v));
    }
    forEach(fn, self) {
      for (const [k, v] of this) fn.call(self, v, k, this);
    }
    *entries() {
      for (const k of [...this._h.keys()].sort()) yield [k, this._h.get(k)];
    }
    *keys() {
      for (const [k] of this.entries()) yield k;
    }
    *values() {
      for (const [, v] of this.entries()) yield v;
    }
    [Symbol.iterator]() {
      return this.entries();
    }
    get [Symbol.toStringTag]() {
      return "Headers";
    }
  }

  // --------------------------------------------------------------- bodies
  const isBytes = (v) => v instanceof ArrayBuffer || ArrayBuffer.isView(v);
  function multipart(form) {
    const boundary = "----HeadlessChicken" + Math.random().toString(36).slice(2) + Date.now().toString(36);
    const quote = (s) => String(s).replace(/\r?\n/g, "%0D%0A").replace(/"/g, "%22");
    const parts = [];
    for (const [name, value] of form.entries()) {
      const file = typeof value === "object";
      parts.push(`--${boundary}\r\nContent-Disposition: form-data; name="${quote(name)}"${file ? `; filename="${quote(value.name)}"\r\nContent-Type: ${value.type || "application/octet-stream"}` : ""}\r\n\r\n`, value, "\r\n");
    }
    parts.push(`--${boundary}--\r\n`);
    return [web().toBytes(new Blob(parts)), `multipart/form-data; boundary=${boundary}`];
  }
  // A body as [text, bytes or stream, content type].
  function readBody(body) {
    if (body == null) return [null, null];
    if (typeof body === "string") return [body, "text/plain;charset=UTF-8"];
    if (body instanceof URLSearchParams) return [body.toString(), "application/x-www-form-urlencoded;charset=UTF-8"];
    if (isBytes(body)) return [web().bytesOf(body).slice(), null];
    if (body instanceof Blob) return [web().toBytes(body), body.type || null];
    if (body instanceof FormData) return multipart(body);
    if (body instanceof ReadableStream) return [body, null];
    return [String(body), "text/plain;charset=UTF-8"];
  }
  async function drain(stream) {
    const parts = [];
    for await (const part of stream) parts.push(typeof part === "string" ? F.encode(part) : web().bytesOf(part));
    return web().concat(parts);
  }
  // What requests and responses share.
  class Body {
    _take(body) {
      [this._body, this._kind] = readBody(body);
      this.bodyUsed = false;
      if (this._kind && !this.headers.has("content-type")) this.headers.set("content-type", this._kind);
    }
    async _read() {
      if (this.bodyUsed || this._stream?.locked) throw new TypeError("The body was read already");
      if (this._body !== null) this.bodyUsed = true;
      const body = this._stream ?? this._body ?? "";
      return body instanceof ReadableStream ? drain(body) : body;
    }
    get body() {
      if (this._body === null) return null;
      if (this._body instanceof ReadableStream) return this._body;
      return (this._stream ??= ReadableStream.from([typeof this._body === "string" ? F.encode(this._body) : this._body]));
    }
    async text() {
      const body = await this._read();
      return typeof body === "string" ? body.replace(/^\ufeff/, "") : F.decode(latin1(body));
    }
    async json() {
      return JSON.parse(await this.text());
    }
    async bytes() {
      const body = await this._read();
      return typeof body === "string" ? F.encode(body) : body;
    }
    async arrayBuffer() {
      const bytes = await this.bytes();
      return bytes.byteLength === bytes.buffer.byteLength ? bytes.buffer : bytes.slice().buffer;
    }
    async blob() {
      return new Blob([await this.bytes()], { type: this.headers.get("content-type") ?? "" });
    }
    async formData() {
      const form = new FormData();
      const type = this.headers.get("content-type") ?? "";
      const text = await this.text();
      const boundary = /boundary="?([^";]+)/i.exec(type)?.[1];
      if (!boundary) {
        for (const [k, v] of new URLSearchParams(text)) form.append(k, v);
        return form;
      }
      for (const part of text.split(`--${boundary}`).slice(1, -1)) {
        const [head, ...rest] = part.replace(/^\r\n/, "").split("\r\n\r\n");
        const value = rest.join("\r\n\r\n").replace(/\r\n$/, "");
        const name = /name="([^"]*)"/i.exec(head)?.[1] ?? "";
        const file = /filename="([^"]*)"/i.exec(head)?.[1];
        const kind = /content-type:\s*(.+)/i.exec(head)?.[1]?.trim();
        form.append(name, file === undefined ? value : new File([value], file, { type: kind }));
      }
      return form;
    }
    _copyBody(to) {
      if (this.bodyUsed) throw new TypeError("The body was read already");
      const stream = this._stream ?? (this._body instanceof ReadableStream ? this._body : null);
      if (stream) {
        const [a, b] = stream.tee();
        this._stream = this._body = a;
        to._body = b;
      } else to._body = this._body;
      to._kind = this._kind;
    }
  }
  class Response extends Body {
    constructor(body = null, init = {}) {
      super();
      const status = init.status ?? 200;
      if (!(status >= 200 && status <= 599)) throw new RangeError(`The status ${status} is not valid`);
      if (body != null && [204, 205, 304].includes(status)) throw new TypeError(`A response with status ${status} has no body`);
      this.status = status;
      this.statusText = init.statusText ?? "";
      this.headers = new Headers(init.headers);
      this.url = "";
      this.redirected = false;
      this.type = "default";
      this._take(body);
    }
    get ok() {
      return this.status >= 200 && this.status < 300;
    }
    static json(data, init) {
      const headers = new Headers(init?.headers);
      if (!headers.has("content-type")) headers.set("content-type", "application/json");
      return new Response(JSON.stringify(data), { ...init, headers });
    }
    static error() {
      return Object.assign(new Response(), { type: "error", status: 0 });
    }
    static redirect(url, status = 302) {
      return new Response(null, { status, headers: { location: new URL(url, location.href).href } });
    }
    clone() {
      const copy = new Response(null, this);
      this._copyBody(copy);
      return Object.assign(copy, { url: this.url, redirected: this.redirected, type: this.type });
    }
  }
  class Request extends Body {
    constructor(input, init = {}) {
      super();
      const from = input instanceof Request ? input : null;
      const url = from ? from.url : (F.resolve(String(input), null) ?? null);
      if (url === null) throw new TypeError(`Invalid URL: ${input}`);
      this.url = url;
      const method = String(init.method ?? from?.method ?? "GET");
      this.method = /^(get|head|post|put|delete|options)$/i.test(method) ? method.toUpperCase() : method;
      this.headers = new Headers(init.headers ?? from?.headers);
      for (const [k, fallback] of Object.entries({ mode: "cors", credentials: "same-origin", cache: "default", redirect: "follow", referrer: "about:client", referrerPolicy: "", integrity: "", keepalive: false })) {
        this[k] = init[k] ?? from?.[k] ?? fallback;
      }
      this.destination = "";
      this.signal = init.signal ?? from?.signal ?? new AbortController().signal;
      if (init.body != null && (this.method === "GET" || this.method === "HEAD")) throw new TypeError(`A ${this.method} request has no body`);
      if (init.body != null) this._take(init.body);
      else {
        this._take(null);
        if (from && from._body !== null) {
          this._body = from._stream ?? from._body;
          from.bodyUsed = true;
        }
      }
    }
    clone() {
      const copy = new Request(this.url, { ...this, body: undefined });
      this._copyBody(copy);
      return copy;
    }
  }
  for (const C of [Request, Response]) Object.defineProperty(C.prototype, Symbol.toStringTag, { value: C === Request ? "Request" : "Response", configurable: true });

  // ------------------------------------------------------------- requests
  // Requests run in parallel; Rust calls back as each one finishes.
  const loading = new Map();
  const CREDENTIALS = { omit: 0, "same-origin": 1, include: 2 };
  function load(method, url, headers, body, credentials, done) {
    if (/^blob:/i.test(url)) {
      const blob = web().blobAt(url);
      const bytes = blob && web().toBytes(blob);
      setTimeout(() => (blob ? done(200, bytes, ["content-type", blob.type, "content-length", String(bytes.length)], url) : done(0)), 0);
      return 0;
    }
    const binary = body !== null && typeof body !== "string";
    const id = F.fetch(url, method, [...headers].flat(), binary ? latin1(body) : body, binary, CREDENTIALS[credentials] ?? 1);
    loading.set(id, done);
    return id;
  }
  const pairs = (flat) => flat.reduce((out, v, i) => (i % 2 ? out[out.length - 1].push(v) : out.push([v]), out), []);

  async function fetch(input, init) {
    const request = new Request(input, init);
    const { signal } = request;
    if (signal.aborted) throw signal.reason;
    let body = request._body;
    if (body instanceof ReadableStream) body = await drain(body);
    return new Promise((resolve, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
      load(request.method, request.url, request.headers, body, request.credentials, (status, body, headers, url) => {
        if (!status) return reject(new TypeError("Failed to fetch"));
        url ??= request.url;
        if (request.redirect === "error" && url !== request.url) return reject(new TypeError("Failed to fetch"));
        const empty = [204, 205, 304].includes(status);
        const response = new Response(null, { headers: pairs(headers) });
        response._body = empty ? null : body;
        // Not only the statuses the constructor accepts.
        Object.assign(response, { status, statusText: STATUS[status] ?? "", url, redirected: url !== request.url.replace(/#.*/, ""), type: new URL(url).origin === location.origin ? "basic" : "cors" });
        resolve(response);
      });
    });
  }
  const STATUS = { 200: "OK", 201: "Created", 202: "Accepted", 204: "No Content", 301: "Moved Permanently", 302: "Found", 304: "Not Modified", 400: "Bad Request", 401: "Unauthorized", 403: "Forbidden", 404: "Not Found", 409: "Conflict", 422: "Unprocessable Entity", 429: "Too Many Requests", 500: "Internal Server Error", 502: "Bad Gateway", 503: "Service Unavailable" };

  class XMLHttpRequestEventTarget extends EventTarget {}
  class XMLHttpRequestUpload extends XMLHttpRequestEventTarget {}
  class XMLHttpRequest extends XMLHttpRequestEventTarget {
    constructor() {
      super();
      this.onreadystatechange = null;
      this.readyState = 0;
      this.responseType = "";
      this.timeout = 0;
      this.withCredentials = false;
      this.upload = new XMLHttpRequestUpload();
      this._clear();
    }
    _clear() {
      this.status = 0;
      this.statusText = "";
      this.responseURL = "";
      this._answer = null;
      this._headers = [];
    }
    open(method, url, _async, user, password) {
      this._clear();
      this._method = String(method).toUpperCase();
      this._url = F.resolve(String(url), null) ?? String(url);
      this._sent = new Headers();
      if (user != null) this._sent.set("authorization", "Basic " + btoa(`${user}:${password ?? ""}`));
      this._run = (this._run ?? 0) + 1;
      this._state(1);
    }
    setRequestHeader(k, v) {
      if (this.readyState !== 1) throw new DOMException("The request is not open", "InvalidStateError");
      this._sent.append(k, v);
    }
    getResponseHeader(name) {
      const wanted = String(name).toLowerCase();
      const found = this._headers.filter(([k]) => k === wanted);
      return found.length ? found.map(([, v]) => v).join(", ") : null;
    }
    getAllResponseHeaders() {
      return this._headers.map(([k, v]) => `${k}: ${v}\r\n`).join("");
    }
    overrideMimeType() {}
    get responseText() {
      if (this.responseType !== "" && this.responseType !== "text") throw new DOMException("The response is not text", "InvalidStateError");
      return this._text();
    }
    _text() {
      const body = this._answer ?? "";
      return typeof body === "string" ? body : (this._decoded ??= F.decode(latin1(body)));
    }
    get response() {
      const kind = this.responseType;
      if (kind === "" || kind === "text") return this._text();
      if (this.readyState !== 4 || this._answer === null) return null;
      if (this._made === undefined) {
        const bytes = () => (typeof this._answer === "string" ? F.encode(this._answer) : this._answer);
        if (kind === "arraybuffer") this._made = bytes().slice().buffer;
        else if (kind === "blob") this._made = new Blob([bytes()], { type: this.getResponseHeader("content-type") ?? "" });
        else if (kind === "document") this._made = this.responseXML;
        else {
          try {
            this._made = JSON.parse(this._text());
          } catch {
            this._made = null;
          }
        }
      }
      return this._made;
    }
    get responseXML() {
      if (this.readyState !== 4 || this._answer === null) return null;
      const type = this.getResponseHeader("content-type") ?? "";
      return /xml|html/.test(type) ? new DOMParser().parseFromString(this._text(), type.split(";")[0]) : null;
    }
    _state(state) {
      this.readyState = state;
      this.dispatchEvent(new Event("readystatechange"));
    }
    _tell(type, loaded = 0, total = 0, to = this) {
      to.dispatchEvent(new ProgressEvent(type, { loaded, total, lengthComputable: total > 0 }));
    }
    _end(type) {
      this._run++;
      this._state(4);
      this._tell(type);
      this._tell("loadend");
    }
    abort() {
      const busy = this._busy;
      this._busy = false;
      this._clear();
      if (busy) this._end("abort");
      this.readyState = 0;
    }
    send(body = null) {
      if (this.readyState !== 1 || this._busy) throw new DOMException("The request is not open", "InvalidStateError");
      this._busy = true;
      this._made = this._decoded = undefined;
      const [data, kind] = this._method === "GET" || this._method === "HEAD" ? [null, null] : readBody(body);
      if (kind && !this._sent.has("content-type")) this._sent.set("content-type", kind);
      const run = this._run;
      this._tell("loadstart");
      const timer = this.timeout > 0 ? setTimeout(() => {
        if (run !== this._run) return;
        this._busy = false;
        this._end("timeout");
      }, this.timeout) : 0;
      load(this._method, this._url, this._sent, data, this.withCredentials ? "include" : "same-origin", (status, answer, headers, url) => {
        if (run !== this._run) return;
        clearTimeout(timer);
        this._busy = false;
        if (!status) return this._end("error");
        this.status = status;
        this.statusText = STATUS[status] ?? "";
        this.responseURL = url ?? this._url;
        this._headers = pairs(headers);
        if (data !== null) {
          this._tell("progress", data.length, data.length, this.upload);
          this._tell("load", data.length, data.length, this.upload);
          this._tell("loadend", data.length, data.length, this.upload);
        }
        this._state(2);
        this._answer = answer;
        this._state(3);
        this._tell("progress", answer.length, answer.length);
        this._state(4);
        this._tell("load", answer.length, answer.length);
        this._tell("loadend", answer.length, answer.length);
      });
    }
  }
  const constants = (C, names) =>
    names.forEach((name, value) => {
      for (const target of [C, C.prototype]) Object.defineProperty(target, name, { value, enumerable: true });
    });
  constants(XMLHttpRequest, ["UNSENT", "OPENED", "HEADERS_RECEIVED", "LOADING", "DONE"]);
  for (const type of ["loadstart", "progress", "abort", "error", "load", "timeout", "loadend"]) XMLHttpRequestEventTarget.prototype["on" + type] = null;

  function sendBeacon(url, body = null) {
    const [data, kind] = readBody(body);
    load("POST", F.resolve(String(url), null) ?? String(url), new Headers(kind ? { "content-type": kind } : {}), data, "include", () => {});
    return true;
  }

  // ---------------------------------------------------- open connections
  const connections = new Map();
  class WebSocket extends EventTarget {
    constructor(url, protocols = []) {
      super();
      const target = new URL(String(url), location.href);
      if (target.protocol === "http:") target.protocol = "ws:";
      if (target.protocol === "https:") target.protocol = "wss:";
      if (!/^wss?:$/.test(target.protocol)) throw new DOMException(`"${url}" is not a WebSocket address`, "SyntaxError");
      const offered = [protocols].flat().map(String);
      if (new Set(offered).size !== offered.length || !offered.every((p) => TOKEN.test(p))) throw new DOMException("The protocols are not valid", "SyntaxError");
      this.url = target.href;
      this.readyState = 0;
      this.bufferedAmount = 0;
      this.binaryType = "blob";
      this.protocol = this.extensions = "";
      this.onopen = this.onmessage = this.onerror = this.onclose = null;
      this._id = F.connect(this.url, offered);
      connections.set(this._id, this);
    }
    _heard(kind, data, code) {
      if (kind === 0) {
        this.protocol = data;
        this.readyState = 1;
        this.dispatchEvent(new Event("open"));
      } else if (kind === 3) {
        connections.delete(this._id);
        this.readyState = 3;
        if (code === 1006) {
          if (data) console.warn(`WebSocket ${this.url}: ${data}`);
          this.dispatchEvent(new Event("error"));
        }
        this.dispatchEvent(new CloseEvent("close", { code, reason: code === 1006 ? "" : data, wasClean: code !== 1006 }));
      } else {
        const value = kind === 1 ? data : this.binaryType === "arraybuffer" ? data.buffer : new Blob([data]);
        this.dispatchEvent(new MessageEvent("message", { data: value, origin: new URL(this.url).origin }));
      }
    }
    send(data) {
      if (this.readyState === 0) throw new DOMException("The connection is not open yet", "InvalidStateError");
      if (this.readyState !== 1) return;
      const [body] = readBody(data);
      if (typeof body === "string") F.say(this._id, 1, body, 0);
      else F.say(this._id, 2, latin1(body), 0);
    }
    close(code = 1000, reason = "") {
      if (code !== 1000 && !(code >= 3000 && code <= 4999)) throw new DOMException(`The code ${code} is not allowed`, "InvalidAccessError");
      if (this.readyState >= 2) return;
      this.readyState = 2;
      F.say(this._id, 3, String(reason), code);
    }
  }
  constants(WebSocket, ["CONNECTING", "OPEN", "CLOSING", "CLOSED"]);

  class EventSource extends EventTarget {
    constructor(url, { withCredentials = false } = {}) {
      super();
      this.url = new URL(String(url), location.href).href;
      this.withCredentials = !!withCredentials;
      this.readyState = 0;
      this.onopen = this.onmessage = this.onerror = null;
      this._text = "";
      this._lastId = "";
      this._id = F.connect(this.url, []);
      connections.set(this._id, this);
    }
    _heard(kind, data) {
      if (this.readyState === 2) return;
      if (kind === 0) {
        this.readyState = 1;
        this.dispatchEvent(new Event("open"));
      } else if (kind === 3) {
        connections.delete(this._id);
        this.readyState = 2;
        this.dispatchEvent(new Event("error"));
      } else {
        this._text = (this._text + data).replace(/\r\n?/g, "\n");
        for (let end; (end = this._text.indexOf("\n\n")) >= 0; ) {
          const block = this._text.slice(0, end);
          this._text = this._text.slice(end + 2);
          this._block(block);
        }
      }
    }
    _block(block) {
      const lines = [];
      let type = "message";
      for (const line of block.split("\n")) {
        const [, field, value = ""] = /^([^:]*)(?:: ?([^]*))?$/.exec(line);
        if (field === "data") lines.push(value);
        else if (field === "event") type = value || "message";
        else if (field === "id") this._lastId = value;
      }
      if (lines.length) this.dispatchEvent(new MessageEvent(type, { data: lines.join("\n"), lastEventId: this._lastId, origin: new URL(this.url).origin }));
    }
    close() {
      if (this.readyState === 2) return;
      this.readyState = 2;
      connections.delete(this._id);
      F.say(this._id, 3, "", 1000);
    }
  }
  constants(EventSource, ["CONNECTING", "OPEN", "CLOSED"]);

  I.provide("net", {
    Headers, Request, Response, XMLHttpRequest, XMLHttpRequestEventTarget, XMLHttpRequestUpload, WebSocket, EventSource, fetch, sendBeacon, load,
    fetched(id, status, body, headers, url) {
      const done = loading.get(id);
      loading.delete(id);
      done?.(status, body, headers, url);
    },
    heard: (id, kind, data, code) => connections.get(id)?._heard(kind, data, code),
  });
});
