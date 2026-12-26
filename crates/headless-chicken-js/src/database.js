// IndexedDB, kept in memory for as long as the page lives. Loaded into a page
// the first time a script asks for `indexedDB`.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { EventTarget, Event, addTimer, chunk } = I;
  const copy = (v) => chunk("data").structuredClone(v);
  const fail = (message, name) => new DOMException(message, name);
  const later = (fn) => addTimer(fn, 0, [], false);

  // ---------------------------------------------------------------- keys
  // Order: numbers, dates, strings, bytes, arrays.
  const rank = (k) => (typeof k === "number" ? 1 : k instanceof Date ? 2 : typeof k === "string" ? 3 : Array.isArray(k) ? 5 : 4);
  function compare(a, b, depth = 0) {
    const by = rank(a) - rank(b);
    if (by) return Math.sign(by);
    if (rank(a) < 4) {
      const [x, y] = a instanceof Date ? [a.getTime(), b.getTime()] : [a, b];
      return x < y ? -1 : x > y ? 1 : 0;
    }
    if (depth > 32) return 0;
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      const c = compare(a[i], b[i], depth + 1);
      if (c) return c;
    }
    return Math.sign(a.length - b.length);
  }
  function toKey(v, depth = 0) {
    if (typeof v === "string" || (typeof v === "number" && v === v)) return v;
    if (v instanceof Date && !isNaN(v)) return new Date(v);
    if (v instanceof ArrayBuffer) return new Uint8Array(v).slice();
    if (ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength).slice();
    if (Array.isArray(v) && depth < 32) return v.map((x) => toKey(x, depth + 1));
    throw fail("The value is not a valid key", "DataError");
  }
  const fromKey = (k) => (k instanceof Uint8Array ? k.slice().buffer : Array.isArray(k) ? k.map(fromKey) : k);
  function at(value, path) {
    if (Array.isArray(path)) {
      const parts = path.map((p) => at(value, p));
      return parts.includes(undefined) ? undefined : parts;
    }
    if (path === "") return value;
    let v = value;
    for (const name of path.split(".")) {
      if (v == null) return undefined;
      v = v[name];
    }
    return v;
  }
  const keyOr = (v) => {
    try {
      return v === undefined ? undefined : toKey(v);
    } catch {
      return undefined;
    }
  };

  class IDBKeyRange {
    static _make(lower, upper, lowerOpen, upperOpen) {
      const range = Object.create(IDBKeyRange.prototype);
      if (lower !== undefined && upper !== undefined) {
        const c = compare(lower, upper);
        if (c > 0 || (!c && (lowerOpen || upperOpen))) throw fail("The range is empty", "DataError");
      }
      return Object.assign(range, { lower, upper, lowerOpen: !!lowerOpen, upperOpen: !!upperOpen });
    }
    static only(v) { const k = toKey(v); return this._make(k, k, false, false); }
    static lowerBound(v, open) { return this._make(toKey(v), undefined, open, true); }
    static upperBound(v, open) { return this._make(undefined, toKey(v), true, open); }
    static bound(a, b, aOpen, bOpen) { return this._make(toKey(a), toKey(b), aOpen, bOpen); }
    includes(v) { return within(this, toKey(v)); }
  }
  const within = (range, k) => {
    if (!range) return true;
    if (range.lower !== undefined) {
      const c = compare(k, range.lower);
      if (c < 0 || (!c && range.lowerOpen)) return false;
    }
    if (range.upper !== undefined) {
      const c = compare(k, range.upper);
      if (c > 0 || (!c && range.upperOpen)) return false;
    }
    return true;
  };
  const toRange = (v) => (v == null ? null : v instanceof IDBKeyRange ? v : IDBKeyRange.only(v));

  // Sorted lists of `{ key, primary?, value? }`.
  function place(list, key, primary) {
    let [low, high] = [0, list.length];
    while (low < high) {
      const mid = (low + high) >> 1;
      const c = compare(list[mid].key, key) || (primary === undefined ? 0 : compare(list[mid].primary, primary));
      if (c < 0) low = mid + 1;
      else high = mid;
    }
    return low;
  }
  function select(list, range) {
    const from = range?.lower === undefined ? 0 : place(list, range.lower);
    const out = [];
    for (let i = from; i < list.length; i++) {
      if (within(range, list[i].key)) out.push(list[i]);
      else if (range.upper !== undefined && compare(list[i].key, range.upper) > 0) break;
    }
    return out;
  }

  const names = (list) => Object.assign([...list].sort(), { contains(name) { return this.includes(name); }, item(i) { return this[i] ?? null; } });

  // ------------------------------------------------ requests, transactions
  class IDBRequest extends EventTarget {
    constructor(source = null, transaction = null) {
      super();
      Object.assign(this, { source, transaction, readyState: "pending", _result: undefined, _error: null, onsuccess: null, onerror: null });
    }
    get result() {
      if (this.readyState === "pending") throw fail("The request has not finished", "InvalidStateError");
      return this._result;
    }
    get error() {
      if (this.readyState === "pending") throw fail("The request has not finished", "InvalidStateError");
      return this._error;
    }
  }
  class IDBOpenDBRequest extends IDBRequest {
    constructor() {
      super();
      this.onblocked = this.onupgradeneeded = null;
    }
  }
  class IDBVersionChangeEvent extends Event {
    constructor(type, { oldVersion = 0, newVersion = null } = {}) {
      super(type);
      Object.assign(this, { oldVersion, newVersion });
    }
  }
  function settle(request, result, error) {
    request.readyState = "done";
    request._result = result;
    request._error = error ?? null;
    const event = error ? new Event("error", { bubbles: true, cancelable: true }) : new Event("success");
    const { transaction } = request;
    let proceed = request.dispatchEvent(event);
    // Errors go on to the transaction and the database.
    for (const target of error && transaction ? [transaction, transaction.db] : []) {
      const again = new Event("error", { bubbles: true, cancelable: true });
      if (!target.dispatchEvent(again)) proceed = false;
    }
    if (error && transaction && proceed) transaction._abort(error);
    return proceed;
  }

  class IDBTransaction extends EventTarget {
    constructor(db, stores, mode) {
      super();
      Object.assign(this, { db, mode, durability: "default", error: null, _stores: stores, _queue: [], _undo: [], _state: "waiting", _running: false, oncomplete: null, onerror: null, onabort: null });
      db._data.waiting.push(this);
      later(() => pump(db._data));
    }
    get objectStoreNames() {
      return names(this._stores);
    }
    objectStore(name) {
      if (this._state === "done") throw fail("The transaction has finished", "InvalidStateError");
      const data = this._stores.includes(name) && this.db._data.stores.get(name);
      if (!data) throw fail(`There is no object store "${name}" in the transaction`, "NotFoundError");
      this._opened ??= new Map();
      if (!this._opened.has(name)) this._opened.set(name, new IDBObjectStore(data, this));
      return this._opened.get(name);
    }
    _ask(source, work) {
      if (this._state === "done") throw fail("The transaction has finished", "TransactionInactiveError");
      const request = new IDBRequest(source, this);
      this._again(request, work);
      return request;
    }
    _again(request, work) {
      request.readyState = "pending";
      this._queue.push([request, work]);
      if (this._state === "active") this._run();
    }
    _run() {
      if (this._running) return;
      this._running = true;
      later(() => {
        this._running = false;
        if (this._state !== "active") return;
        const next = this._queue.shift();
        if (!next) return this._finish("complete");
        const [request, work] = next;
        let result;
        let error;
        try {
          result = work(request);
        } catch (e) {
          error = e;
        }
        settle(request, result, error);
        if (this._state === "active") this._run();
      });
    }
    commit() {}
    abort() {
      if (this._state === "done") throw fail("The transaction has finished", "InvalidStateError");
      this._abort(null);
    }
    _abort(error) {
      if (this._state === "done") return;
      this.error = error;
      for (const undo of this._undo.reverse()) undo();
      const left = this._queue.splice(0);
      this._finish("abort");
      for (const [request] of left) {
        request.readyState = "done";
        request._error = fail("The transaction was aborted", "AbortError");
        later(() => request.dispatchEvent(new Event("error", { bubbles: true, cancelable: true })));
      }
    }
    _finish(type) {
      this._state = "done";
      this._undo = [];
      const { waiting } = this.db._data;
      waiting.splice(waiting.indexOf(this), 1);
      const tell = () => {
        this.dispatchEvent(new Event(type, { bubbles: type === "abort" }));
        this._after?.(type);
        pump(this.db._data);
      };
      if (type === "abort") later(tell);
      else tell();
    }
    _must(write) {
      if (write && this.mode === "readonly") throw fail("The transaction is read-only", "ReadOnlyError");
    }
  }
  // Starts every transaction that no earlier one stands in the way of.
  function pump(data) {
    const held = [];
    for (const t of [...data.waiting]) {
      const free = held.every((h) => (h.mode === "readonly" && t.mode === "readonly") || !h._stores.some((s) => t._stores.includes(s)));
      held.push(t);
      if (free && t._state === "waiting") {
        t._state = "active";
        t._run();
      }
    }
  }

  // ----------------------------------------------------- stores & indexes
  function indexKeys(index, value) {
    const found = at(value, index.keyPath);
    if (index.multiEntry && Array.isArray(found)) {
      const keys = [];
      for (const k of found.map(keyOr)) if (k !== undefined && !keys.some((other) => !compare(other, k))) keys.push(k);
      return keys;
    }
    const k = keyOr(found);
    return k === undefined ? [] : [k];
  }
  function addToIndex(index, primary, value) {
    for (const key of indexKeys(index, value)) index.records.splice(place(index.records, key, primary), 0, { key, primary, value });
  }
  function dropRecord(store, record) {
    store.records.splice(place(store.records, record.key), 1);
    for (const index of store.indexes.values()) index.records = index.records.filter((r) => compare(r.primary, record.key));
  }
  function addRecord(store, key, value) {
    store.records.splice(place(store.records, key), 0, { key, primary: key, value });
    for (const index of store.indexes.values()) addToIndex(index, key, value);
  }
  const at0 = (store, key) => {
    const record = store.records[place(store.records, key)];
    return record && !compare(record.key, key) ? record : undefined;
  };

  class Source {
    constructor(data, transaction) {
      this._d = data;
      this._t = transaction;
    }
    get name() { return this._d.name; }
    get keyPath() { return this._d.keyPath; }
    _read(range, pick) {
      const wanted = toRange(range);
      return this._t._ask(this, () => pick(select(this._d.records, wanted)));
    }
    get(key) { return this._read(this._some(key), ([r]) => (r ? copy(r.value) : undefined)); }
    getKey(key) { return this._read(this._some(key), ([r]) => (r ? fromKey(r.primary) : undefined)); }
    getAll(range, count) { return this._read(range, (all) => all.slice(0, count || undefined).map((r) => copy(r.value))); }
    getAllKeys(range, count) { return this._read(range, (all) => all.slice(0, count || undefined).map((r) => fromKey(r.primary))); }
    count(range) { return this._read(range, (all) => all.length); }
    _some(key) {
      if (key == null) throw fail("A key is needed", "DataError");
      return key;
    }
    openCursor(range, direction = "next") { return this._open(range, direction, true); }
    openKeyCursor(range, direction = "next") { return this._open(range, direction, false); }
    _open(range, direction, values) {
      const wanted = toRange(range);
      const cursor = Object.create((values ? IDBCursorWithValue : IDBCursor).prototype);
      const request = this._t._ask(this, () => cursor._move(1));
      Object.assign(cursor, { source: this, direction, request, _range: wanted, _last: null, _values: values });
      return request;
    }
  }
  class IDBIndex extends Source {
    get objectStore() { return this._store; }
    get unique() { return this._d.unique; }
    get multiEntry() { return this._d.multiEntry; }
  }
  class IDBObjectStore extends Source {
    get transaction() { return this._t; }
    get autoIncrement() { return this._d.autoIncrement; }
    get indexNames() { return names(this._d.indexes.keys()); }
    add(value, key) { return this._put(value, key, false); }
    put(value, key) { return this._put(value, key, true); }
    _put(value, key, replace) {
      this._t._must(true);
      const store = this._d;
      const { keyPath } = store;
      const kept = copy(value);
      let k = key === undefined ? undefined : toKey(key);
      if (keyPath !== null) {
        if (key !== undefined) throw fail("The store takes keys from its values", "DataError");
        const inside = at(kept, keyPath);
        k = inside === undefined ? undefined : toKey(inside);
      }
      if (k === undefined && !store.autoIncrement) throw fail("The value has no key", "DataError");
      return this._t._ask(this, () => {
        const next = store.next;
        if (k === undefined) {
          k = store.next++;
          if (keyPath !== null) {
            const path = keyPath.split(".");
            const last = path.pop();
            let o = kept;
            for (const p of path) o = o[p] ??= {};
            o[last] = k;
          }
        } else if (store.autoIncrement && typeof k === "number" && k >= store.next) store.next = Math.floor(k) + 1;
        const old = at0(store, k);
        if (old && !replace) throw fail("The key exists already", "ConstraintError");
        for (const index of store.indexes.values()) {
          if (!index.unique) continue;
          for (const key of indexKeys(index, kept)) {
            const other = index.records[place(index.records, key)];
            if (other && !compare(other.key, key) && compare(other.primary, k)) throw fail(`The index "${index.name}" has the key already`, "ConstraintError");
          }
        }
        if (old) dropRecord(store, old);
        addRecord(store, k, kept);
        this._t._undo.push(() => {
          dropRecord(store, { key: k });
          if (old) addRecord(store, old.key, old.value);
          store.next = next;
        });
        return fromKey(k);
      });
    }
    delete(range) {
      this._t._must(true);
      const wanted = toRange(this._some(range));
      return this._t._ask(this, () => {
        for (const record of select(this._d.records, wanted)) {
          dropRecord(this._d, record);
          this._t._undo.push(() => addRecord(this._d, record.key, record.value));
        }
      });
    }
    clear() {
      this._t._must(true);
      return this._t._ask(this, () => {
        const store = this._d;
        const old = [store.records, [...store.indexes.values()].map((index) => [index, index.records])];
        store.records = [];
        for (const index of store.indexes.values()) index.records = [];
        this._t._undo.push(() => {
          store.records = old[0];
          for (const [index, records] of old[1]) index.records = records;
        });
      });
    }
    index(name) {
      const data = this._d.indexes.get(name);
      if (!data) throw fail(`There is no index "${name}"`, "NotFoundError");
      return Object.assign(new IDBIndex(data, this._t), { _store: this });
    }
    createIndex(name, keyPath, { unique = false, multiEntry = false } = {}) {
      upgrading(this._t);
      const store = this._d;
      if (store.indexes.has(name)) throw fail(`There is an index "${name}" already`, "ConstraintError");
      const index = { name: String(name), keyPath, unique: !!unique, multiEntry: !!multiEntry, records: [] };
      for (const record of store.records) addToIndex(index, record.key, record.value);
      store.indexes.set(index.name, index);
      this._t._undo.push(() => store.indexes.delete(index.name));
      return this.index(index.name);
    }
    deleteIndex(name) {
      upgrading(this._t);
      const index = this.index(name)._d;
      this._d.indexes.delete(name);
      this._t._undo.push(() => this._d.indexes.set(name, index));
    }
  }
  function upgrading(transaction) {
    if (transaction?.mode !== "versionchange") throw fail("Only possible while the database is being upgraded", "InvalidStateError");
    if (transaction._state === "done") throw fail("The transaction has finished", "TransactionInactiveError");
  }

  class IDBCursor {
    get key() { return this._at && fromKey(this._at.key); }
    get primaryKey() { return this._at && fromKey(this._at.primary); }
    // Moves on from the last record, which may be gone by now.
    _move(steps, key, primary) {
      const back = this.direction.startsWith("prev");
      const unique = this.direction.endsWith("unique");
      const sign = back ? -1 : 1;
      const order = (a, b) => compare(a.key, b.key) || compare(a.primary, b.primary);
      let list = select(this.source._d.records, this._range);
      if (unique) list = list.filter((r, i) => !i || compare(list[i - 1].key, r.key));
      if (back) list.reverse();
      const last = this._last;
      const rest = list.filter((r) => {
        if (last && (unique ? compare(r.key, last.key) : order(r, last)) * sign <= 0) return false;
        if (key === undefined) return true;
        const c = compare(r.key, key) * sign;
        return c > 0 || (!c && (primary === undefined || compare(r.primary, primary) * sign >= 0));
      });
      const found = rest[steps - 1];
      this._last = this._at = found;
      if (!found) return null;
      if (this._values) this._value = copy(found.value);
      return this;
    }
    _next(...args) {
      if (this.request.readyState === "pending") throw fail("The cursor is moving", "InvalidStateError");
      if (!this._at) throw fail("The cursor has reached the end", "InvalidStateError");
      this.request.transaction._again(this.request, () => this._move(...args));
    }
    continue(key) { this._next(1, key === undefined ? undefined : toKey(key)); }
    continuePrimaryKey(key, primary) { this._next(1, toKey(key), toKey(primary)); }
    advance(count) {
      if (!(count > 0)) throw new TypeError("The count must be positive");
      this._next(count);
    }
    get _place() { return this.source instanceof IDBIndex ? this.source._store : this.source; }
    update(value) {
      const store = this._place;
      return store._d.keyPath === null ? store.put(value, this.primaryKey) : store.put(value);
    }
    delete() { return this._place.delete(this.primaryKey); }
  }
  class IDBCursorWithValue extends IDBCursor {
    get value() { return this._value; }
  }

  // ----------------------------------------------------------- databases
  const databases = new Map();
  class IDBDatabase extends EventTarget {
    constructor(data) {
      super();
      Object.assign(this, { name: data.name, _data: data, _closed: false, onversionchange: null, onclose: null, onabort: null, onerror: null });
      data.open.add(this);
    }
    get version() { return this._data.version; }
    get objectStoreNames() { return names(this._data.stores.keys()); }
    createObjectStore(name, { keyPath = null, autoIncrement = false } = {}) {
      upgrading(this._upgrade);
      const { stores } = this._data;
      name = String(name);
      if (stores.has(name)) throw fail(`There is an object store "${name}" already`, "ConstraintError");
      stores.set(name, { name, keyPath, autoIncrement: !!autoIncrement, next: 1, records: [], indexes: new Map() });
      this._upgrade._stores.push(name);
      this._upgrade._undo.push(() => stores.delete(name));
      return this._upgrade.objectStore(name);
    }
    deleteObjectStore(name) {
      upgrading(this._upgrade);
      const { stores } = this._data;
      const store = stores.get(name);
      if (!store) throw fail(`There is no object store "${name}"`, "NotFoundError");
      stores.delete(name);
      this._upgrade._opened?.delete(name);
      this._upgrade._stores.splice(this._upgrade._stores.indexOf(name), 1);
      this._upgrade._undo.push(() => stores.set(name, store));
    }
    transaction(wanted, mode = "readonly") {
      if (this._closed) throw fail("The database is closed", "InvalidStateError");
      const stores = typeof wanted === "string" ? [wanted] : [...wanted].map(String);
      if (!stores.length) throw fail("No object stores given", "InvalidAccessError");
      for (const name of stores) if (!this._data.stores.has(name)) throw fail(`There is no object store "${name}"`, "NotFoundError");
      if (mode !== "readonly" && mode !== "readwrite") throw new TypeError(`"${mode}" is not a mode`);
      return new IDBTransaction(this, stores, mode);
    }
    close() {
      this._closed = true;
      this._data.open.delete(this);
      later(() => this._data.changes.next?.());
    }
  }
  // Opening, upgrading and deleting one database happen one after another.
  function enqueue(data, job) {
    data.changes.push(job);
    if (data.changes.length === 1) later(job);
  }
  function done(data) {
    data.changes.shift();
    data.changes.next = null;
    if (data.changes.length) later(data.changes[0]);
  }
  function whenAlone(data, event, request, proceed) {
    for (const db of [...data.open]) db.dispatchEvent(new IDBVersionChangeEvent("versionchange", event));
    if (!data.open.size) return proceed();
    request.dispatchEvent(new IDBVersionChangeEvent("blocked", event));
    data.changes.next = () => {
      if (data.open.size) return;
      data.changes.next = null;
      proceed();
    };
  }
  const known = (name) => {
    if (!databases.has(name)) databases.set(name, { name, version: 0, stores: new Map(), open: new Set(), waiting: [], changes: [] });
    return databases.get(name);
  };
  class IDBFactory {
    open(name, version) {
      if (version !== undefined && !(Number(version) >= 1)) throw new TypeError("The version must be at least 1");
      const data = known(String(name));
      const request = new IDBOpenDBRequest();
      enqueue(data, () => {
        const old = data.version;
        const wanted = version === undefined ? old || 1 : Math.floor(version);
        const finish = (result, error) => {
          done(data);
          settle(request, result, error);
        };
        if (wanted < old) return finish(undefined, fail("The database has a newer version", "VersionError"));
        if (wanted === old) return finish(new IDBDatabase(data));
        whenAlone(data, { oldVersion: old, newVersion: wanted }, request, () => {
          data.version = wanted;
          const db = new IDBDatabase(data);
          const transaction = new IDBTransaction(db, [...data.stores.keys()], "versionchange");
          db._upgrade = request.transaction = transaction;
          transaction._undo.push(() => (data.version = old));
          Object.assign(request, { readyState: "done", _result: db });
          transaction._after = (type) => {
            db._upgrade = request.transaction = null;
            if (type === "complete" && !db._closed) return finish(db);
            db.close();
            finish(undefined, transaction.error ?? fail("The upgrade was aborted", "AbortError"));
          };
          request.dispatchEvent(new IDBVersionChangeEvent("upgradeneeded", { oldVersion: old, newVersion: wanted }));
        });
      });
      return request;
    }
    deleteDatabase(name) {
      const data = known(String(name));
      const request = new IDBOpenDBRequest();
      enqueue(data, () =>
        whenAlone(data, { oldVersion: data.version, newVersion: null }, request, () => {
          data.version = 0;
          data.stores = new Map();
          done(data);
          settle(request, undefined);
        }),
      );
      return request;
    }
    async databases() {
      return [...databases.values()].filter((d) => d.version).map(({ name, version }) => ({ name, version }));
    }
    cmp(a, b) {
      return compare(toKey(a), toKey(b));
    }
  }

  I.provide("database", {
    indexedDB: new IDBFactory(), IDBFactory, IDBDatabase, IDBObjectStore, IDBIndex, IDBKeyRange, IDBTransaction, IDBRequest, IDBOpenDBRequest, IDBCursor, IDBCursorWithValue, IDBVersionChangeEvent,
  });
});
