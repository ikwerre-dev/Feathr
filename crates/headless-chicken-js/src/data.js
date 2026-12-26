// Copies of values, files, cryptography and measurements. Loaded into a page
// the first time a script uses one of them.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, window, Event, EventTarget, latin1, chunk, addTimer } = I;
  const web = () => chunk("webapis");
  const later = (fn) => addTimer(fn, 0, [], false);
  const fail = (message, name) => new DOMException(message, name);

  // --------------------------------------------------- structured clone
  const WRAPPED = ["Boolean", "Number", "String", "BigInt"];
  const ERRORS = { Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
  // Copies without recursion, so that a deep value cannot overflow.
  function structuredClone(value, { transfer = [] } = {}) {
    const copies = new Map();
    const todo = [];
    const refuse = (what) => {
      throw fail(`${what} could not be cloned`, "DataCloneError");
    };
    const moved = new Set(transfer);
    const copy = (v) => {
      if (typeof v === "symbol") refuse("A symbol");
      if (typeof v === "function") refuse(`The function ${v.name}`);
      if (typeof v !== "object" || v === null) return v;
      const known = copies.get(v);
      if (known) return known;
      let out;
      const kind = Object.prototype.toString.call(v).slice(8, -1);
      if (Array.isArray(v)) out = new Array(v.length);
      // By name, as values of workers and frames have classes of their own.
      else if (kind === "Date") out = new Date(v.getTime());
      else if (kind === "RegExp") out = new RegExp(v.source, v.flags);
      else if (kind === "Map") out = new Map();
      else if (kind === "Set") out = new Set();
      else if (kind === "ArrayBuffer") out = moved.has(v) ? v.transfer() : v.slice(0);
      else if (kind === "SharedArrayBuffer") out = v;
      else if (ArrayBuffer.isView(v) && kind !== "DataView") out = new globalThis[kind](copy(v.buffer), v.byteOffset, v.length);
      else if (kind === "DataView") out = new DataView(copy(v.buffer), v.byteOffset, v.byteLength);
      else if (kind === "Error") {
        const C = ERRORS[v.name] ?? Error;
        out = Object.create(C.prototype);
        for (const k of ["message", "stack", "cause"]) {
          if (Object.hasOwn(v, k)) Object.defineProperty(out, k, { value: k === "cause" ? copy(v[k]) : String(v[k]), writable: true, configurable: true, enumerable: false });
        }
      } else if (WRAPPED.includes(kind)) out = Object(v.valueOf());
      else if (v instanceof web().DOMException) out = new DOMException(v.message, v.name);
      else if (v instanceof web().Blob || v._b || v instanceof CryptoKey || kind === "ImageData" || kind === "ImageBitmap" || kind === "OffscreenCanvas" || v instanceof DOMRect) out = v; // Never change.
      else if (moved.has(v)) out = v;
      else if (v instanceof I.Node || v instanceof EventTarget || v instanceof Event || v instanceof Promise || v instanceof WeakMap || v instanceof WeakSet || v === window) refuse(`A ${kind}`);
      else out = {};
      copies.set(v, out);
      if (Array.isArray(v) || kind === "Object" || out instanceof Map || out instanceof Set) todo.push([v, out]);
      return out;
    };
    const result = copy(value);
    while (todo.length) {
      const [from, to] = todo.pop();
      if (to instanceof Map) for (const [k, v] of [...from]) to.set(copy(k), copy(v));
      else if (to instanceof Set) for (const v of [...from]) to.add(copy(v));
      else for (const k of Object.keys(from)) to[k] = copy(from[k]);
    }
    return result;
  }

  // --------------------------------------------------------------- files
  const blobs = new Map();
  const objectUrl = (blob) => {
    if (!(blob instanceof web().Blob)) throw new TypeError("createObjectURL needs a Blob");
    const url = `blob:${window.origin}/${crypto.randomUUID()}`;
    blobs.set(url, blob);
    return url;
  };
  const blobAt = (url) => blobs.get(url.split("#")[0]) ?? I.host()?.blobAt(url) ?? null;
  const dataUrl = (type, bytes) => `data:${type || "application/octet-stream"};base64,${btoa(latin1(bytes))}`;

  class FileReader extends EventTarget {
    constructor() {
      super();
      this.readyState = 0;
      this.result = this.error = null;
      this.onloadstart = this.onprogress = this.onload = this.onabort = this.onerror = this.onloadend = null;
    }
    _read(blob, convert) {
      if (!(blob instanceof web().Blob)) throw new TypeError("The argument is not a Blob");
      if (this.readyState === 1) throw fail("The reader is busy", "InvalidStateError");
      this.readyState = 1;
      this.result = this.error = null;
      const job = (this._job = {});
      const fire = (type) => this.dispatchEvent(new (web().ProgressEvent)(type, { lengthComputable: true, loaded: blob.size, total: blob.size }));
      later(() => {
        if (this._job !== job) return;
        fire("loadstart");
        this.result = convert(web().toBytes(blob));
        this.readyState = 2;
        if (blob.size) fire("progress");
        fire("load");
        if (this.readyState !== 1) fire("loadend");
      });
    }
    readAsText(blob, label) {
      this._read(blob, (bytes) => new TextDecoder(label ?? /charset=([^;]+)/i.exec(blob.type)?.[1] ?? "utf-8").decode(bytes));
    }
    readAsDataURL(blob) {
      this._read(blob, (bytes) => dataUrl(blob.type, bytes));
    }
    readAsArrayBuffer(blob) {
      this._read(blob, (bytes) => bytes.slice().buffer);
    }
    readAsBinaryString(blob) {
      this._read(blob, latin1);
    }
    abort() {
      if (this.readyState !== 1) return;
      this._job = null;
      this.readyState = 2;
      this.result = null;
      for (const type of ["abort", "loadend"]) this.dispatchEvent(new (web().ProgressEvent)(type));
    }
  }
  for (const [i, k] of ["EMPTY", "LOADING", "DONE"].entries()) FileReader[k] = FileReader.prototype[k] = i;

  // -------------------------------------------------------- cryptography
  const bytesOf = (v) => web().bytesOf(v);
  const run = (op, name, args = [], number = 0) => F.crypto(op, name, args.map(latin1), number);
  const must = (out, message = "The operation failed") => {
    if (!out) throw fail(message, "OperationError");
    return out[0];
  };
  const unsupported = (what) => fail(`${what} is not supported`, "NotSupportedError");
  const buffer = (bytes) => bytes.slice().buffer;
  const hashOf = (hash) => {
    const name = String(hash?.name ?? hash).toUpperCase();
    if (!/^SHA-(1|256|384|512)$/.test(name)) throw unsupported(`The hash ${name}`);
    return name;
  };
  function randomBytes(n) {
    return run("random", "", [], n)[0];
  }
  function getRandomValues(array) {
    if (!ArrayBuffer.isView(array) || /^(Float|DataView)/.test(array.constructor.name)) throw fail("The argument is not an array of integers", "TypeMismatchError");
    if (array.byteLength > 65536) throw fail("At most 65536 bytes at a time", "QuotaExceededError");
    new Uint8Array(array.buffer, array.byteOffset, array.byteLength).set(randomBytes(array.byteLength));
    return array;
  }
  function randomUUID() {
    const bytes = randomBytes(16);
    bytes[6] = (bytes[6] & 15) | 64;
    bytes[8] = (bytes[8] & 63) | 128;
    const hex = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
    return hex.replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-");
  }

  const secrets = new WeakMap();
  class CryptoKey {
    constructor() {
      throw new TypeError("Illegal constructor");
    }
  }
  function makeKey(type, algorithm, extractable, usages, bytes) {
    const key = Object.create(CryptoKey.prototype);
    for (const [k, value] of Object.entries({ type, algorithm, extractable: !!extractable, usages: [...usages] })) Object.defineProperty(key, k, { value, enumerable: true });
    secrets.set(key, bytes);
    return key;
  }
  const NAMES = Object.fromEntries("AES-GCM AES-CBC AES-CTR AES-KW HMAC PBKDF2 HKDF ECDSA ECDH Ed25519 X25519 RSASSA-PKCS1-v1_5 RSA-PSS RSA-OAEP".split(" ").map((n) => [n.toLowerCase(), n]));
  const normal = (algorithm) => {
    const given = typeof algorithm === "string" ? { name: algorithm } : { ...algorithm };
    given.name = NAMES[String(given.name).toLowerCase()];
    if (!given.name) throw unsupported(`The algorithm ${algorithm?.name ?? algorithm}`);
    return given;
  };
  const family = ({ name, namedCurve }) => (name.startsWith("RSA") ? "RSA" : (namedCurve ?? name));
  const signer = (algorithm, key) => {
    const { name } = key.algorithm;
    if (name === "Ed25519") return name;
    return `${name === "ECDSA" ? key.algorithm.namedCurve : name}/${name === "ECDSA" ? hashOf(algorithm.hash) : key.algorithm.hash.name}`;
  };

  // DER, as far as keys need it.
  const der = (tag, ...parts) => {
    const body = web().concat(parts);
    const n = body.length;
    const size = n < 128 ? [n] : n < 256 ? [129, n] : [130, n >> 8, n & 255];
    return web().concat([Uint8Array.of(tag, ...size), body]);
  };
  const integer = (bytes) => {
    let i = 0;
    while (i < bytes.length - 1 && !bytes[i]) i++;
    const digits = bytes.subarray(i);
    return digits[0] & 128 ? der(2, Uint8Array.of(0), digits) : der(2, digits);
  };
  // The elements in a DER value.
  const elements = (bytes) => {
    const out = [];
    for (let at = 0; at + 1 < bytes.length; ) {
      let n = bytes[at + 1];
      let start = at + 2;
      if (n & 128) {
        const digits = n & 127;
        n = 0;
        for (let i = 0; i < digits; i++) n = n * 256 + bytes[start++];
      }
      if (start + n > bytes.length) throw fail("The key is not valid", "DataError");
      out.push(bytes.subarray(start, (at = start + n)));
    }
    return out;
  };
  const RSA_ID = Uint8Array.of(6, 9, 42, 134, 72, 134, 247, 13, 1, 1, 1, 5, 0);
  const IDS = {
    RSA: RSA_ID,
    "P-256": Uint8Array.of(6, 7, 42, 134, 72, 206, 61, 2, 1, 6, 8, 42, 134, 72, 206, 61, 3, 1, 7),
    "P-384": Uint8Array.of(6, 7, 42, 134, 72, 206, 61, 2, 1, 6, 5, 43, 129, 4, 0, 34),
    "P-521": Uint8Array.of(6, 7, 42, 134, 72, 206, 61, 2, 1, 6, 5, 43, 129, 4, 0, 35),
    Ed25519: Uint8Array.of(6, 3, 43, 101, 112),
    X25519: Uint8Array.of(6, 3, 43, 101, 110),
  };
  const toSpki = (kind, bytes) => der(48, der(48, IDS[kind]), der(3, Uint8Array.of(0), bytes));
  const encode64 = (bytes) => btoa(latin1(bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  const decode64 = (text) => Uint8Array.from(atob(String(text).replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
  const RSA_PARTS = ["n", "e", "d", "p", "q", "dp", "dq", "qi"];
  const PRIVATE = /^(sign|decrypt|unwrapKey|deriveKey|deriveBits)$/;

  function keyAlgorithm(given, kind, bytes) {
    const { name } = given;
    if (name.startsWith("AES")) return { name, length: bytes.length * 8 };
    if (name === "HMAC") return { name, hash: { name: hashOf(given.hash) }, length: given.length ?? bytes.length * 8 };
    if (kind === "RSA") {
      const [n, e] = elements(elements(bytes)[0]);
      const modulus = n[0] ? n : n.subarray(1);
      return { name, hash: { name: hashOf(given.hash) }, modulusLength: modulus.length * 8, publicExponent: e.slice() };
    }
    return given.namedCurve ? { name, namedCurve: given.namedCurve } : { name };
  }
  function importKey(format, data, given, extractable, usages) {
    const algorithm = normal(given);
    const kind = family(algorithm);
    const secret = /^(AES|HMAC|PBKDF2|HKDF)/.test(kind);
    if (!secret && !IDS[kind]) throw unsupported(`The curve ${kind}`);
    let type = secret ? "secret" : "public";
    let bytes;
    if (format === "jwk") {
      if (secret) bytes = decode64(data.k);
      else if (kind === "RSA") {
        const numbers = RSA_PARTS.filter((k) => data[k] !== undefined).map((k) => integer(decode64(data[k])));
        if (data.d === undefined) bytes = der(48, ...numbers);
        else {
          type = "private";
          bytes = der(48, integer(Uint8Array.of(0)), der(48, RSA_ID), der(4, der(48, integer(Uint8Array.of(0)), ...numbers)));
        }
      } else {
        const point = data.y === undefined ? decode64(data.x) : web().concat([Uint8Array.of(4), decode64(data.x), decode64(data.y)]);
        if (data.d === undefined) bytes = point;
        else {
          type = "private";
          bytes = must(run("import", kind, [decode64(data.d), point]), "The key is not valid");
        }
      }
    } else {
      bytes = bytesOf(data).slice();
      if (format === "spki") bytes = elements(elements(bytes)[0])[1].slice(1);
      else if (format === "pkcs8") type = "private";
      else if (format !== "raw") throw new TypeError(`"${format}" is not a key format`);
    }
    if (kind.startsWith("AES") && ![16, 24, 32].includes(bytes.length)) throw fail("AES keys have 128, 192 or 256 bits", "DataError");
    let open = bytes;
    if (type === "private") {
      open = run("public", kind, [bytes])?.[0];
      if (!open) throw fail("The key is not valid", "DataError");
    }
    return makeKey(type, keyAlgorithm(algorithm, kind, open), extractable, usages, bytes);
  }
  function exportKey(format, key) {
    if (!key.extractable) throw fail("The key cannot be exported", "InvalidAccessError");
    const bytes = secrets.get(key);
    const kind = family(key.algorithm);
    const common = { ext: true, key_ops: [...key.usages] };
    if (format === "raw" && key.type !== "private") return buffer(bytes);
    if (format === "spki" && key.type === "public") return buffer(toSpki(kind, bytes));
    if (format === "pkcs8" && key.type === "private") return buffer(bytes);
    if (format !== "jwk") throw unsupported(`Exporting a ${key.type} key as ${format}`);
    if (key.type === "secret") {
      const { name, hash } = key.algorithm;
      const alg = name === "HMAC" ? `HS${hash.name.slice(4)}` : `A${bytes.length * 8}${name.slice(4)}`;
      return { kty: "oct", k: encode64(bytes), alg, ...common };
    }
    const open = key.type === "private" ? must(run("public", kind, [bytes])) : bytes;
    if (kind === "RSA") {
      const inner = key.type === "private" ? elements(elements(elements(bytes)[0])[2])[0] : elements(bytes)[0];
      const numbers = elements(inner).slice(key.type === "private" ? 1 : 0);
      const { name, hash } = key.algorithm;
      const alg = { "RSASSA-PKCS1-v1_5": "RS", "RSA-PSS": "PS", "RSA-OAEP": "RSA-OAEP-" }[name] + hash.name.slice(4);
      return { kty: "RSA", alg: alg.replace("-OAEP-1", "-OAEP"), ...Object.fromEntries(numbers.map((v, i) => [RSA_PARTS[i], encode64(v[0] || v.length === 1 ? v : v.subarray(1))])), ...common };
    }
    const curve = /^P-/.test(kind);
    const half = (open.length - 1) / 2;
    const jwk = curve ? { kty: "EC", crv: kind, x: encode64(open.subarray(1, 1 + half)), y: encode64(open.subarray(1 + half)) } : { kty: "OKP", crv: kind, x: encode64(open) };
    if (key.type === "private") jwk.d = encode64(must(run("secret", kind, [bytes])));
    return { ...jwk, ...common };
  }
  function generateKey(given, extractable, usages) {
    const algorithm = normal(given);
    const kind = family(algorithm);
    if (kind.startsWith("AES") || kind === "HMAC") {
      const bits = algorithm.length ?? (kind === "HMAC" ? (/384|512/.test(hashOf(algorithm.hash)) ? 1024 : 512) : 0);
      if (kind !== "HMAC" && ![128, 192, 256].includes(bits)) throw fail("AES keys have 128, 192 or 256 bits", "OperationError");
      return importKey("raw", randomBytes(bits >> 3), algorithm, extractable, usages);
    }
    if (!IDS[kind]) throw unsupported(`Making keys for ${kind}`);
    const made = run("generate", kind, [], algorithm.modulusLength ?? 0);
    if (!made) throw unsupported("A key of this size");
    const [open, bytes] = made;
    const about = keyAlgorithm(algorithm, kind, open);
    return {
      publicKey: makeKey("public", about, true, usages.filter((u) => /^(verify|encrypt|wrapKey)$/.test(u)), open),
      privateKey: makeKey("private", about, extractable, usages.filter((u) => PRIVATE.test(u)), bytes),
    };
  }
  function use(key, usage, algorithm) {
    if (!(key instanceof CryptoKey)) throw new TypeError("The argument is not a CryptoKey");
    if (algorithm && algorithm.name !== key.algorithm.name) throw fail("The key is for another algorithm", "InvalidAccessError");
    if (!key.usages.includes(usage)) throw fail(`The key cannot be used to ${usage}`, "InvalidAccessError");
    return secrets.get(key);
  }
  function seal(encrypt, given, key, data, usage = encrypt ? "encrypt" : "decrypt") {
    const algorithm = normal(given);
    const bytes = use(key, usage, algorithm);
    const { name } = algorithm;
    if (name === "RSA-OAEP") return must(run(encrypt ? "seal" : "unseal", key.algorithm.hash.name, [encrypt ? toSpki("RSA", bytes) : bytes, data, algorithm.label ? bytesOf(algorithm.label) : new Uint8Array()]));
    if (name === "AES-GCM" && (algorithm.tagLength ?? 128) !== 128) throw unsupported("A shorter tag");
    if (name === "AES-GCM" && algorithm.iv?.byteLength !== 12) throw unsupported("An initialization vector that does not have 12 bytes");
    const iv = bytesOf(name === "AES-CTR" ? algorithm.counter : algorithm.iv);
    return must(run(encrypt ? "encrypt" : "decrypt", name, [bytes, iv, data, algorithm.additionalData ? bytesOf(algorithm.additionalData) : new Uint8Array()]));
  }
  const four = (n) => Uint8Array.of(n >>> 24, n >>> 16, n >>> 8, n);
  function derive(given, key, length, usage) {
    const algorithm = normal(given);
    const bytes = use(key, usage, algorithm);
    const size = length == null ? null : length / 8;
    switch (algorithm.name) {
      case "PBKDF2":
        return must(run("pbkdf2", hashOf(algorithm.hash), [bytes, bytesOf(algorithm.salt), four(size)], algorithm.iterations), "Too much work, or not a valid length");
      case "HKDF":
        return must(run("hkdf", hashOf(algorithm.hash), [bytes, bytesOf(algorithm.salt), bytesOf(algorithm.info)], size));
      default: {
        const shared = must(run("agree", family(key.algorithm), [bytes, secrets.get(algorithm.public)]));
        if (size !== null && size > shared.length) throw fail("There are not that many bits", "OperationError");
        return size === null ? shared : shared.slice(0, size);
      }
    }
  }
  const methods = {
    digest: (hash, data) => buffer(must(run("digest", hashOf(hash), [bytesOf(data)]))),
    generateKey: (algorithm, extractable, usages) => generateKey(algorithm, extractable, usages),
    importKey: (...args) => importKey(...args),
    exportKey: (format, key) => exportKey(format, key),
    encrypt: (algorithm, key, data) => buffer(seal(true, algorithm, key, bytesOf(data))),
    decrypt: (algorithm, key, data) => buffer(seal(false, algorithm, key, bytesOf(data))),
    sign(given, key, data) {
      const algorithm = normal(given);
      const bytes = use(key, "sign", algorithm);
      if (algorithm.name === "HMAC") return buffer(must(run("hmac", key.algorithm.hash.name, [bytes, bytesOf(data)])));
      return buffer(must(run("sign", signer(algorithm, key), [bytes, bytesOf(data)])));
    },
    verify(given, key, signature, data) {
      const algorithm = normal(given);
      const bytes = use(key, "verify", algorithm);
      if (algorithm.name === "HMAC") {
        const [want, got] = [must(run("hmac", key.algorithm.hash.name, [bytes, bytesOf(data)])), bytesOf(signature)];
        return want.length === got.length && want.every((b, i) => b === got[i]);
      }
      return must(run("verify", signer(algorithm, key), [bytes, bytesOf(data), bytesOf(signature)]))[0] === 1;
    },
    deriveBits: (algorithm, key, length) => buffer(derive(algorithm, key, length, "deriveBits")),
    deriveKey(algorithm, key, target, extractable, usages) {
      const wanted = normal(target);
      const length = /^(HKDF|PBKDF2)$/.test(wanted.name) ? null : (wanted.length ?? (/384|512/.test(wanted.hash?.name ?? wanted.hash) ? 1024 : 512));
      return importKey("raw", derive(algorithm, key, length, "deriveKey"), wanted, extractable, usages);
    },
    wrapKey(format, key, wrapping, algorithm) {
      const out = exportKey(format, key);
      return buffer(seal(true, algorithm, wrapping, format === "jwk" ? new TextEncoder().encode(JSON.stringify(out)) : new Uint8Array(out), "wrapKey"));
    },
    unwrapKey(format, wrapped, unwrapping, algorithm, target, extractable, usages) {
      const plain = seal(false, algorithm, unwrapping, bytesOf(wrapped), "unwrapKey");
      return importKey(format, format === "jwk" ? JSON.parse(new TextDecoder().decode(plain)) : plain, target, extractable, usages);
    },
  };
  class SubtleCrypto {}
  for (const [name, method] of Object.entries(methods)) SubtleCrypto.prototype[name] = { async [name](...args) { return method(...args); } }[name];
  const subtle = new SubtleCrypto();

  // -------------------------------------------------------- measurements
  const entries = [];
  const watchers = new Set();
  class PerformanceEntry {
    constructor(name, entryType, startTime, duration, extra) {
      Object.assign(this, { name: String(name), entryType, startTime, duration }, extra);
    }
    toJSON() {
      return { ...this };
    }
  }
  class PerformanceMark extends PerformanceEntry {
    constructor(name, options = {}) {
      super(name, "mark", options.startTime ?? performance.now(), 0, { detail: options.detail ?? null });
    }
  }
  class PerformanceMeasure extends PerformanceEntry {}
  function record(entry) {
    if (entries.length < 10000) entries.push(entry);
    for (const watcher of watchers) watcher._hear(entry);
    return entry;
  }
  const at = (mark) => {
    if (typeof mark === "number") return mark;
    const found = entries.findLast((e) => e.entryType === "mark" && e.name === mark);
    if (found) return found.startTime;
    if (mark in performance.timing) return 0;
    throw fail(`There is no mark "${mark}"`, "SyntaxError");
  };
  const list = (all) => ({
    getEntries: () => [...all],
    getEntriesByType: (type) => all.filter((e) => e.entryType === type),
    getEntriesByName: (name, type) => all.filter((e) => e.name === name && (!type || e.entryType === type)),
  });
  const measuring = {
    mark: (name, options) => record(new PerformanceMark(name, options)),
    measure(name, from, to) {
      const o = typeof from === "object" && from ? from : { start: from, end: to };
      const end = o.end !== undefined ? at(o.end) : o.duration !== undefined && o.start !== undefined ? at(o.start) + o.duration : performance.now();
      const start = o.start !== undefined ? at(o.start) : o.duration !== undefined ? end - o.duration : 0;
      return record(new PerformanceMeasure(name, "measure", start, end - start, { detail: o.detail ?? null }));
    },
    clear(type, name) {
      for (let i = entries.length; i--; ) if (entries[i].entryType === type && (name === undefined || entries[i].name === name)) entries.splice(i, 1);
    },
    ...list(entries),
    getEntries: () => [...entries].sort((a, b) => a.startTime - b.startTime),
  };
  class PerformanceObserver {
    static supportedEntryTypes = ["mark", "measure"];
    constructor(callback) {
      this._cb = callback;
      this._types = new Set();
      this._seen = [];
    }
    observe({ entryTypes, type, buffered } = {}) {
      for (const t of entryTypes ?? [type]) this._types.add(t);
      watchers.add(this);
      if (buffered) for (const entry of entries) if (entry.entryType === type) this._hear(entry);
    }
    _hear(entry) {
      if (!this._types.has(entry.entryType)) return;
      this._seen.push(entry);
      if (this._seen.length > 1) return;
      later(() => {
        const seen = this.takeRecords();
        if (seen.length) this._cb.call(this, list(seen), this);
      });
    }
    takeRecords() {
      return this._seen.splice(0);
    }
    disconnect() {
      watchers.delete(this);
      this._seen = [];
    }
  }

  // ------------------------------------------------------------- channels
  const channels = new Set();
  class BroadcastChannel extends EventTarget {
    constructor(name) {
      super();
      this.name = String(name);
      this.onmessage = this.onmessageerror = null;
      channels.add(this);
    }
    postMessage(data) {
      if (!channels.has(this)) throw fail("The channel is closed", "InvalidStateError");
      for (const other of channels) {
        if (other === this || other.name !== this.name) continue;
        const copy = structuredClone(data);
        later(() => channels.has(other) && other.dispatchEvent(new (web().MessageEvent)("message", { data: copy, origin: window.origin })));
      }
    }
    close() {
      channels.delete(this);
    }
  }
  function postMessage(data, target) {
    const origin = typeof target === "object" ? target?.targetOrigin : target;
    if (origin && origin !== "*" && origin !== "/" && new URL(origin).origin !== window.origin) return;
    const copy = structuredClone(data);
    later(() => window.dispatchEvent(new (web().MessageEvent)("message", { data: copy, origin: window.origin, source: window })));
  }

  I.provide("data", {
    structuredClone, objectUrl, blobAt, blobs, dataUrl, FileReader, getRandomValues, randomUUID, subtle, SubtleCrypto, CryptoKey,
    measuring, PerformanceEntry, PerformanceMark, PerformanceMeasure, PerformanceObserver, BroadcastChannel, postMessage,
  });
});
