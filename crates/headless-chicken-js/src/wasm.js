// WebAssembly. Functions run as JavaScript that wasm.rs writes for them, the
// first time each is called.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, latin1, chunk } = I;
  const PAGE = 65536;
  const MAX_PAGES = 65536;
  const [CompileError, LinkError, RuntimeError] = ["CompileError", "LinkError", "RuntimeError"].map(
    (name) =>
      ({
        [name]: class extends Error {
          get name() {
            return name;
          }
        },
      })[name],
  );
  const trap = (what) => {
    throw new RuntimeError(what);
  };
  const bytesOf = (source) => {
    if (ArrayBuffer.isView(source)) return new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
    if (Object.prototype.toString.call(source) === "[object ArrayBuffer]") return new Uint8Array(source);
    throw new TypeError("WebAssembly needs an ArrayBuffer or a view of one");
  };
  const hidden = (object, values) => {
    for (const [name, value] of Object.entries(values)) Object.defineProperty(object, name, { value, writable: true });
    return object;
  };

  // --------------------------------------------------------------- numbers
  const scratch = new DataView(new ArrayBuffer(8));
  const [W, U, N, B] = [BigInt.asIntN, BigInt.asUintN, Number, BigInt];
  const [LOW, HIGH, TOP] = [-(2n ** 63n), 2n ** 63n - 1n, 2n ** 64n - 1n];
  const pop = (v) => {
    v -= (v >>> 1) & 0x55555555;
    v = (v & 0x33333333) + ((v >>> 2) & 0x33333333);
    return Math.imul((v + (v >>> 4)) & 0x0f0f0f0f, 0x01010101) >>> 24;
  };
  const upper = (v) => N(W(32, v >> 32n));
  const lower = (v) => N(W(32, v));
  const inRange = (v, low, high) => {
    if (v !== v) trap("invalid conversion to integer");
    v = Math.trunc(v);
    if (v < low || v > high) trap("integer overflow");
    return v;
  };
  const zero = () => trap("integer divide by zero");
  const outside = (what) => trap(`${what} access out of bounds`);
  const { abs, ceil, floor, trunc, sqrt, min, max } = Math;
  const helpers = {
    trap, abs, ceil, floor, trunc, sqrt, min, max, pop,
    ctz: (v) => (v ? 31 - Math.clz32(v & -v) : 32),
    div(a, b) {
      if (!b) zero();
      if (b === -1 && a === -2147483648) trap("integer overflow");
      return (a / b) | 0;
    },
    divU: (a, b) => (b ? (a / b) | 0 : zero()),
    rem: (a, b) => (b ? (a % b) | 0 : zero()),
    rotl: (v, n) => (v << n) | (v >>> -n),
    clz64: (v) => B(upper(v) ? Math.clz32(upper(v)) : 32 + Math.clz32(lower(v))),
    ctz64: (v) => B(lower(v) ? helpers.ctz(lower(v)) : 32 + helpers.ctz(upper(v))),
    pop64: (v) => B(pop(lower(v)) + pop(upper(v))),
    div64(a, b) {
      if (!b) zero();
      if (b === -1n && a === LOW) trap("integer overflow");
      return a / b;
    },
    div64u: (a, b) => (b ? W(64, a / b) : zero()),
    rem64: (a, b) => (b ? W(64, a % b) : zero()),
    rotl64: (v, n) => W(64, (U(64, v) << n) | (U(64, v) >> (64n - n))),
    near(v) {
      if (!Number.isFinite(v) || v === 0) return v;
      const down = floor(v);
      const rest = v - down;
      const near = rest < 0.5 || (rest === 0.5 && down % 2 === 0) ? down : down + 1;
      return near === 0 && v < 0 ? -0 : near;
    },
    sign: (a, b) => (b < 0 || Object.is(b, -0) ? -abs(a) : abs(a)),
    toI: (v) => inRange(v, -2147483648, 2147483647) | 0,
    toU: (v) => inRange(v, 0, 4294967295) | 0,
    toL(v) {
      return B(inRange(v, -9223372036854775808, 9223372036854774784));
    },
    toUL: (v) => W(64, B(inRange(v, 0, 18446744073709549568))),
    satI: (v) => max(-2147483648, min(2147483647, v || 0)) | 0,
    satU: (v) => max(0, min(4294967295, trunc(v || 0))) | 0,
    satL: (v) => (v !== v ? 0n : v >= 9223372036854775807 ? HIGH : v <= -9223372036854775808 ? LOW : B(trunc(v))),
    satUL: (v) => (v !== v || v <= 0 ? 0n : v >= 18446744073709551615 ? W(64, TOP) : W(64, B(trunc(v)))),
    // Through the nearest number that is odd in its last bit, so that it is
    // not rounded twice.
    toF(v) {
      const size = v < 0n ? -v : v;
      if (size < 1n << 53n) return Math.fround(N(v));
      const kept = ((size >> 11n) | (size & 2047n ? 1n : 0n)) << 11n;
      return Math.fround(N(v < 0n ? -kept : kept));
    },
    bitsF: (v) => (scratch.setFloat32(0, v), scratch.getInt32(0)),
    bitsD: (v) => (scratch.setFloat64(0, v), scratch.getBigInt64(0)),
    fromI: (v) => (scratch.setInt32(0, v), scratch.getFloat32(0)),
    fromL: (v) => (scratch.setBigInt64(0, v), scratch.getFloat64(0)),
    at(table, index, type) {
      const ref = table.e[index >>> 0];
      if (ref === undefined) trap("table index is out of bounds");
      if (ref === null) trap("null function or function signature mismatch");
      if (ref.t !== type) trap("null function or function signature mismatch");
      return ref;
    },
    fill(m, to, value, count) {
      [to, count] = [to >>> 0, count >>> 0];
      if (to + count > m.V.byteLength) outside("memory");
      new Uint8Array(m.V.buffer, to, count).fill(value);
    },
    copy(m, to, from, count) {
      [to, from, count] = [to >>> 0, from >>> 0, count >>> 0];
      if (max(to, from) + count > m.V.byteLength) outside("memory");
      new Uint8Array(m.V.buffer).copyWithin(to, from, from + count);
    },
    tableGet: (table, index) => {
      const ref = table.e[index >>> 0];
      return ref === undefined ? outside("table") : ref;
    },
    tableSet(table, index, ref) {
      if (index >>> 0 >= table.e.length) outside("table");
      table.e[index >>> 0] = ref;
    },
    tableFill(table, to, ref, count) {
      [to, count] = [to >>> 0, count >>> 0];
      if (to + count > table.e.length) outside("table");
      table.e.fill(ref, to, to + count);
    },
    tableCopy(into, table, to, from, count) {
      [to, from, count] = [to >>> 0, from >>> 0, count >>> 0];
      if (to + count > into.e.length || from + count > table.e.length) outside("table");
      const part = table.e.slice(from, from + count);
      for (let i = 0; i < count; i++) into.e[to + i] = part[i];
    },
  };

  // --------------------------------------------------------------- values
  const NAMES = { i32: "i", i64: "I", f32: "f", f64: "d", externref: "x", anyfunc: "c", funcref: "c" };
  const LONG = { i: "i32", I: "i64", f: "f32", d: "f64", x: "externref", c: "funcref" };
  const letterOf = (type) => NAMES[type] ?? (() => { throw new TypeError(`"${type}" is not a type`); })();
  const zeroOf = (type) => (type === "I" ? 0n : type === "x" ? undefined : type === "c" ? null : 0);
  // The function behind an exported one.
  const refs = new WeakMap();
  const fromJs = (v, type) => {
    if (type === "i") return v | 0;
    if (type === "I") return W(64, typeof v === "bigint" ? v : BigInt.asIntN(64, toBig(v)));
    if (type === "f") return Math.fround(v);
    if (type === "d") return +v;
    if (type === "x") return v;
    if (v === null) return null;
    return refs.get(v) ?? (() => { throw new TypeError("The value is not a function of WebAssembly"); })();
  };
  const toBig = (v) => {
    if (typeof v === "number" || v === undefined || v === null) throw new TypeError(`Cannot convert ${v} to a BigInt`);
    return BigInt(v);
  };
  const toJs = (v, type) => (type === "c" ? (v === null ? null : exported(v)) : v);
  // Errors of memory accesses are of JavaScript's kind.
  const translated = (error) => (error instanceof RangeError && !(error instanceof RuntimeError) && /bound/i.test(error.message) ? new RuntimeError("memory access out of bounds") : error);

  // The function scripts see.
  function exported(ref) {
    if (ref.js) return ref.js;
    const [params, results] = ref.t.split(":");
    const types = [...params];
    const fn = {
      [ref.n]: (...args) => {
        let result;
        try {
          result = ref.c(...types.map((type, i) => fromJs(args[i], type)));
        } catch (error) {
          throw translated(error);
        }
        if (!results) return undefined;
        if (results.length < 2) return toJs(result, results);
        return result.map((v, i) => toJs(v, results[i]));
      },
    }[ref.n];
    Object.defineProperty(fn, "length", { value: types.length, configurable: true });
    refs.set(fn, ref);
    ref.js = fn;
    return fn;
  }
  // A function of a script, for WebAssembly to call.
  function imported(fn, type) {
    const known = refs.get(fn);
    if (known) return known.t === type ? known : null;
    const [params, results] = type.split(":");
    const asIs = !/[c]/.test(params);
    return {
      t: type,
      n: fn.name,
      js: null,
      c(...args) {
        const result = fn(...(asIs ? args : args.map((v, i) => toJs(v, params[i]))));
        if (!results) return undefined;
        return results.length === 1 ? fromJs(result, results) : [...result].map((v, i) => fromJs(v, results[i]));
      },
    };
  }

  // ------------------------------------------------------------- objects
  const limits = ({ initial, minimum, maximum } = {}, most, what) => {
    const [from, to] = [Number(initial ?? minimum), maximum === undefined ? undefined : Number(maximum)];
    if (!(from >= 0 && from <= most) || (to !== undefined && !(to >= from))) throw new TypeError(`The size of the ${what} is not valid`);
    return [Math.trunc(from), to];
  };
  class Memory {
    constructor(about) {
      if (typeof about !== "object" || !about) throw new TypeError("A memory needs a description");
      const [from, to] = limits(about, MAX_PAGES, "memory");
      hidden(this, { V: null, _max: Math.min(to ?? MAX_PAGES, MAX_PAGES) });
      this._set(new ArrayBuffer(from * PAGE));
    }
    _set(buffer) {
      this.V = new DataView(buffer);
    }
    get buffer() {
      return this.V.buffer;
    }
    grow(count) {
      const before = this.more(Number(count));
      if (before < 0) throw new RangeError("The memory cannot grow that much");
      return before;
    }
  }
  hidden(Memory.prototype, {
    pages() {
      return this.V.byteLength / PAGE;
    },
    more(count) {
      const before = this.pages();
      const after = before + (count >>> 0);
      if (after > this._max) return -1;
      if (count) {
        try {
          // Scripts that hold the old buffer see it empty.
          this._set(this.V.buffer.transfer(after * PAGE));
        } catch {
          return -1;
        }
      }
      return before;
    },
  });
  class Table {
    constructor(about, value) {
      if (typeof about !== "object" || !about) throw new TypeError("A table needs a description");
      const [from, to] = limits(about, 1e7, "table");
      const type = letterOf(about.element);
      hidden(this, { e: new Array(from).fill(value === undefined ? (zeroOf(type) ?? null) : fromJs(value, type)), _type: type, _max: to });
    }
    get length() {
      return this.e.length;
    }
    _at(index) {
      if (!(index >= 0 && index < this.e.length)) throw new RangeError("The table is not that long");
      return Math.trunc(index);
    }
    get(index) {
      return toJs(this.e[this._at(index)], this._type);
    }
    set(index, value = null) {
      this.e[this._at(index)] = fromJs(value, this._type);
    }
    grow(count, value = null) {
      const before = this.more(count, fromJs(value, this._type));
      if (before < 0) throw new RangeError("The table cannot grow that much");
      return before;
    }
  }
  hidden(Table.prototype, {
    more(count, ref) {
      const before = this.e.length;
      count >>>= 0;
      if (before + count > Math.min(this._max ?? 1e7, 1e7)) return -1;
      for (let i = 0; i < count; i++) this.e.push(ref);
      return before;
    },
  });
  class Global {
    constructor({ value: type, mutable = false }, value) {
      const letter = letterOf(type);
      hidden(this, { v: value === undefined ? zeroOf(letter) : fromJs(value, letter), _type: letter, _mutable: !!mutable });
    }
    get value() {
      return toJs(this.v, this._type);
    }
    set value(value) {
      if (!this._mutable) throw new TypeError("The global cannot be changed");
      this.v = fromJs(value, this._type);
    }
    valueOf() {
      return this.value;
    }
  }

  // ------------------------------------------------------------- modules
  const freed = new FinalizationRegistry((id) => F.wasmDiscard(id));
  class Module {
    constructor(source) {
      const [id, about] = compiled(source);
      hidden(this, { _id: id, _about: about });
      freed.register(this, id);
    }
    static imports(module) {
      return module._about.imports.map(({ module, name, kind }) => ({ module, name, kind }));
    }
    static exports(module) {
      return module._about.exports.map(({ name, kind }) => ({ name, kind }));
    }
    static customSections(module, name) {
      return F.wasmCustom(module._id, String(name)).map((bytes) => bytes.slice().buffer);
    }
  }
  function compiled(source) {
    const [id, text] = F.wasmRead(latin1(bytesOf(source)));
    if (!id) throw new CompileError(`WebAssembly.Module(): ${text}`);
    return [id, JSON.parse(text)];
  }

  class Instance {
    constructor(module, imports) {
      if (!(module instanceof Module)) throw new TypeError("An instance needs a WebAssembly.Module");
      const about = module._about;
      if (about.imports.length && (typeof imports !== "object" || !imports)) throw new TypeError("The module needs imports");
      const [f, g, t, memories] = [[], [], [], []];
      for (const { module: from, name, kind, about: wanted } of about.imports) {
        const where = `import ${from}.${name}`;
        const group = imports[from];
        if (typeof group !== "object" && typeof group !== "function" || !group) throw new TypeError(`${where}: the module is not an object`);
        const value = group[name];
        const wrong = (what) => {
          throw new LinkError(`${where}: ${what}`);
        };
        if (kind === "function") {
          if (typeof value !== "function") wrong("function import requires a callable");
          f.push(imported(value, wanted) ?? wrong("the function has other types"));
        } else if (kind === "global") {
          if (value instanceof Global) {
            if (value._type !== wanted.type || value._mutable !== wanted.mutable) wrong("the global has another type");
            g.push(value);
          } else {
            if (wanted.mutable || (wanted.type === "I" ? typeof value !== "bigint" : /[ifd]/.test(wanted.type) && typeof value !== "number")) wrong("global import must be a number, a BigInt or a WebAssembly.Global");
            g.push(new Global({ value: LONG[wanted.type] }, value));
          }
        } else if (kind === "memory") {
          if (!(value instanceof Memory)) wrong("memory import must be a WebAssembly.Memory");
          if (value.pages() < wanted.min || (wanted.max !== null && value._max > wanted.max)) wrong("the memory has another size");
          memories.push(value);
        } else {
          if (!(value instanceof Table)) wrong("table import requires a WebAssembly.Table");
          if (value.length < wanted.min) wrong("the table is too small");
          t.push(value);
        }
      }
      const evaluate = (code) => (0, eval)(`(f,g,W,I)=>${code}`)(f, g, W, Math.imul);
      const before = f.length;
      const h = Object.create(helpers);
      about.functions.forEach((type, index) => {
        const ref = {
          t: type,
          n: String(before + index),
          js: null,
          c(...args) {
            ref.c = compile(module._id, index);
            return ref.c(...args);
          },
        };
        f.push(ref);
      });
      for (const { min, max, type, init } of about.tables) {
        const table = new Table({ element: LONG[type], initial: min, maximum: max ?? undefined });
        if (init !== "null") table.e.fill(evaluate(init));
        t.push(table);
      }
      for (const { min, max } of about.memories) memories.push(new Memory({ initial: min, maximum: max ?? undefined }));
      for (const { type, mutable, init } of about.globals) {
        const global = new Global({ value: LONG[type], mutable });
        global.v = evaluate(init);
        g.push(global);
      }
      const m = memories[0];
      const compile = (id, index) => {
        const code = F.wasmCode(id, index);
        return (0, eval)(`(f,g,t,m,h,I,Z,F,W,U,N,B)=>${code}`)(f, g, t, m, h, Math.imul, Math.clz32, Math.fround, W, U, N, B);
      };

      const parts = about.data.map((_, i) => i);
      const lists = about.elements.map(({ items }) => items);
      h.init = (m, index, to, from, count) => {
        const bytes = parts[index] === null ? new Uint8Array(0) : F.wasmData(module._id, index);
        [to, from, count] = [to >>> 0, from >>> 0, count >>> 0];
        if (from + count > bytes.length || to + count > m.V.byteLength) outside("memory");
        new Uint8Array(m.V.buffer).set(bytes.subarray(from, from + count), to);
      };
      h.dropData = (index) => (parts[index] = null);
      h.dropElements = (index) => (lists[index] = []);
      h.tableInit = (table, index, to, from, count) => {
        [to, from, count] = [to >>> 0, from >>> 0, count >>> 0];
        const items = lists[index];
        if (from + count > items.length || to + count > table.e.length) outside("table");
        for (let i = 0; i < count; i++) {
          const item = items[from + i];
          table.e[to + i] = typeof item === "number" ? f[item] : evaluate(item);
        }
      };
      about.elements.forEach(({ mode, table, offset, items }, index) => {
        if (mode === 0) h.tableInit(t[table], index, evaluate(offset), 0, items.length);
        if (mode !== 1) h.dropElements(index);
      });
      about.data.forEach(({ offset }, index) => {
        if (offset === null) return;
        const bytes = F.wasmData(module._id, index);
        const to = evaluate(offset) >>> 0;
        if (to + bytes.length > m.V.byteLength) outside("data segment");
        new Uint8Array(m.V.buffer).set(bytes, to);
        h.dropData(index);
      });

      const exports = Object.create(null);
      const kinds = { function: (i) => exported(f[i]), table: (i) => t[i], memory: (i) => memories[i], global: (i) => g[i] };
      for (const { name, kind, index } of about.exports) exports[name] = kinds[kind](index);
      Object.defineProperty(this, "exports", { value: Object.freeze(exports), enumerable: true });
      // Functions are read from the module as long as there are instances.
      hidden(this, { _module: module });
      h.module = module;
      if (about.start !== null) exported(f[about.start])();
    }
  }

  // ----------------------------------------------------------- functions
  const compile = async (source) => new Module(source);
  const instantiate = async (source, imports) => {
    if (source instanceof Module) return new Instance(source, imports);
    const module = new Module(source);
    return { module, instance: new Instance(module, imports) };
  };
  const answered = async (source) => {
    const response = await source;
    if (!(response instanceof chunk("net").Response)) throw new TypeError("The argument is not a Response");
    if (!response.ok) throw new TypeError(`The module answered with ${response.status}`);
    if (!/^application\/wasm\b/i.test(response.headers.get("content-type") ?? "")) throw new TypeError("Incorrect response MIME type. Expected 'application/wasm'.");
    return response.arrayBuffer();
  };
  const WebAssembly = {
    Module, Instance, Memory, Table, Global, CompileError, LinkError, RuntimeError, compile, instantiate,
    validate: (source) => F.wasmValid(latin1(bytesOf(source))),
    compileStreaming: async (source) => compile(await answered(source)),
    instantiateStreaming: async (source, imports) => instantiate(await answered(source), imports),
  };
  for (const [name, C] of Object.entries({ Module, Instance, Memory, Table, Global })) Object.defineProperty(C.prototype, Symbol.toStringTag, { value: `WebAssembly.${name}`, configurable: true });
  Object.defineProperty(WebAssembly, Symbol.toStringTag, { value: "WebAssembly", configurable: true });
  I.provide("wasm", { WebAssembly });
});
