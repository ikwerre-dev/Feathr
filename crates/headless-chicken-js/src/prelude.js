// Headless Chicken DOM prelude. Runs once per page before any page script.
// Builds browser globals on top of the native `__headless_chicken` bindings.
(() => {
  "use strict";
  const F = globalThis.__headless_chicken;
  delete globalThis.__headless_chicken;

  // ---------------------------------------------------------------- utils
  const kebab = (s) => s.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
  const camel = (s) => s.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
  const fmt = (args) =>
    args
      .map((a) => {
        if (typeof a === "string") return a;
        if (a instanceof Error) return `${a.name}: ${a.message}`;
        try {
          return JSON.stringify(a) ?? String(a);
        } catch {
          return String(a);
        }
      })
      .join(" ");

  let consoleLines = 0;
  function makeConsole() {
    const say = (level, args) => {
      // Reports keep 200 lines; formatting more would be wasted work.
      if (++consoleLines <= 200) F.console(level, fmt(args));
    };
    const own = {};
    for (const level of ["log", "info", "warn", "error", "debug"]) own[level] = (...args) => say(level, args);
    for (const name of ["trace", "dir", "dirxml", "table"]) own[name] = own.log;
    own.group = own.groupCollapsed = (...args) => {
      if (args.length) say("log", args);
    };
    own.assert = (ok, ...args) => {
      if (!ok) say("error", ["Assertion failed" + (args.length ? ":" : ""), ...args]);
    };
    const [counts, times] = [new Map(), new Map()];
    own.count = (label = "default") => {
      counts.set(label, (counts.get(label) ?? 0) + 1);
      say("log", [`${label}: ${counts.get(label)}`]);
    };
    own.countReset = (label = "default") => void counts.delete(label);
    own.time = (label = "default") => {
      if (!times.has(label)) times.set(label, performance.now());
    };
    own.timeLog = (label = "default", ...args) => {
      if (times.has(label)) say("log", [`${label}: ${performance.now() - times.get(label)} ms`, ...args]);
    };
    own.timeEnd = (label = "default") => {
      own.timeLog(label);
      times.delete(label);
    };
    for (const name of ["groupEnd", "clear", "timeStamp", "profile", "profileEnd"]) own[name] = () => {};
    return own;
  }

  // --------------------------------------------------------------- events
  const listenerStore = new WeakMap();
  const listenersOf = (target) => {
    let m = listenerStore.get(target);
    if (!m) listenerStore.set(target, (m = new Map()));
    return m;
  };

  class Event {
    constructor(type, init = {}) {
      this.type = String(type);
      this.bubbles = !!init.bubbles;
      this.cancelable = !!init.cancelable;
      this.composed = !!init.composed;
      this.defaultPrevented = false;
      this.target = null;
      this.currentTarget = null;
      this.eventPhase = 0;
      this.timeStamp = performance.now();
      this.isTrusted = false;
      this._stop = false;
      this._stopNow = false;
    }
    preventDefault() {
      if (this.cancelable) this.defaultPrevented = true;
    }
    stopPropagation() {
      this._stop = true;
    }
    stopImmediatePropagation() {
      this._stop = this._stopNow = true;
    }
    composedPath() {
      return this._path ?? [];
    }
  }
  class CustomEvent extends Event {
    constructor(type, init = {}) {
      super(type, init);
      this.detail = init.detail ?? null;
    }
  }
  class UIEvent extends Event {
    constructor(type, init = {}) {
      super(type, init);
      this.view = init.view ?? null;
      this.detail = init.detail ?? 0;
    }
  }
  function readModifiers(event, init) {
    event.altKey = !!init.altKey;
    event.ctrlKey = !!init.ctrlKey;
    event.metaKey = !!init.metaKey;
    event.shiftKey = !!init.shiftKey;
  }
  class MouseEvent extends UIEvent {
    constructor(type, init = {}) {
      super(type, init);
      this.button = init.button ?? 0;
      this.buttons = init.buttons ?? 0;
      this.clientX = this.pageX = this.x = init.clientX ?? 0;
      this.clientY = this.pageY = this.y = init.clientY ?? 0;
      this.screenX = init.screenX ?? 0;
      this.screenY = init.screenY ?? 0;
      this.relatedTarget = init.relatedTarget ?? null;
      readModifiers(this, init);
    }
  }
  class PointerEvent extends MouseEvent {
    constructor(type, init = {}) {
      super(type, init);
      this.pointerId = init.pointerId ?? 0;
      this.pointerType = init.pointerType ?? "";
      this.isPrimary = !!init.isPrimary;
      this.width = init.width ?? 1;
      this.height = init.height ?? 1;
      this.pressure = init.pressure ?? 0;
    }
  }
  // A function, not a table: a table would be built on every page.
  function keyCodeOf(key) {
    switch (key) {
      case "Backspace": return 8;
      case "Tab": return 9;
      case "Enter": return 13;
      case "Escape": return 27;
      case " ": return 32;
      case "ArrowLeft": return 37;
      case "ArrowUp": return 38;
      case "ArrowRight": return 39;
      case "ArrowDown": return 40;
      case "Delete": return 46;
      default: return key.length === 1 ? key.toUpperCase().charCodeAt(0) : 0;
    }
  }
  class KeyboardEvent extends UIEvent {
    constructor(type, init = {}) {
      super(type, init);
      this.key = init.key ?? "";
      this.code = init.code ?? "";
      this.keyCode = this.which = init.keyCode ?? keyCodeOf(this.key);
      this.charCode = type === "keypress" && this.key.length === 1 ? this.key.charCodeAt(0) : 0;
      this.repeat = !!init.repeat;
      this.isComposing = !!init.isComposing;
      readModifiers(this, init);
    }
  }
  class FocusEvent extends UIEvent {
    constructor(type, init = {}) {
      super(type, init);
      this.relatedTarget = init.relatedTarget ?? null;
    }
  }
  class InputEvent extends UIEvent {
    constructor(type, init = {}) {
      super(type, init);
      this.data = init.data ?? null;
      this.inputType = init.inputType ?? "";
      this.isComposing = !!init.isComposing;
    }
  }

  // Inline handlers (`onclick="…"`), compiled once per element and source.
  let inlineHandlers = null;
  function inlineHandler(target, type) {
    if (typeof target.getAttribute !== "function") return null;
    const code = target.getAttribute("on" + type);
    if (!code) return null;
    inlineHandlers ??= new WeakMap();
    let m = inlineHandlers.get(target);
    if (!m) inlineHandlers.set(target, (m = new Map()));
    const key = type + "\0" + code;
    if (!m.has(key)) {
      try {
        m.set(key, new Function("event", code));
      } catch (e) {
        reportError(e);
        m.set(key, null);
      }
    }
    return m.get(key);
  }

  // Runs a target's listeners for one phase. `on…` handlers belong to the
  // bubble phase.
  function invoke(target, event, capture) {
    const list = listenerStore.get(target === window ? windowTarget : target)?.get(event.type);
    if (capture && !list) return;
    event.currentTarget = target;
    const name = "on" + event.type;
    const handler = capture ? null : name in target ? target[name] : inlineHandler(target, event.type);
    if (typeof handler === "function") {
      try {
        if (handler.call(target, event) === false) event.preventDefault();
      } catch (e) {
        reportError(e);
      }
    }
    if (!list) return;
    for (const entry of [...list]) {
      if (event._stopNow) break;
      if (entry.capture !== capture || entry.removed) continue;
      if (entry.once) dropListener(list, entry);
      try {
        if (typeof entry.fn === "function") entry.fn.call(target, event);
        else entry.fn.handleEvent(event);
      } catch (e) {
        reportError(e);
      }
    }
  }

  function dropListener(list, entry) {
    entry.removed = true;
    const i = list.indexOf(entry);
    if (i >= 0) list.splice(i, 1);
  }
  const isCapture = (opts) => (typeof opts === "object" ? !!opts?.capture : !!opts);

  class EventTarget {
    addEventListener(type, fn, opts) {
      if (!fn) return;
      const capture = isCapture(opts);
      const { once, signal } = (typeof opts === "object" && opts) || {};
      if (signal?.aborted) return;
      const m = listenersOf(this);
      if (!m.has(type)) m.set(type, []);
      const list = m.get(type);
      if (list.some((e) => e.fn === fn && e.capture === capture)) return;
      const entry = { fn, once: !!once, capture, removed: false };
      list.push(entry);
      signal?.addEventListener("abort", () => dropListener(list, entry), { once: true });
    }
    removeEventListener(type, fn, opts) {
      const list = listenerStore.get(this)?.get(type);
      const capture = isCapture(opts);
      const entry = list?.find((e) => e.fn === fn && e.capture === capture);
      if (entry) dropListener(list, entry);
    }
    dispatchEvent(event) {
      event.target = this;
      let path = [this];
      // With shadow trees, whom each node on the path takes for the target.
      let targets = null;
      if (this instanceof Node) {
        if (shadows) [path, targets] = shadowPath(this, event);
        else {
          let p = this.parentNode;
          while (p) {
            path.push(p);
            p = p.parentNode;
          }
        }
        if (path[path.length - 1] instanceof Document && event.type !== "load") path.push(window);
      }
      event._path = path;
      event.eventPhase = 1;
      for (let i = path.length - 1; i > 0 && !event._stop; i--) {
        if (targets) aim(event, path[i], targets[i]);
        invoke(path[i], event, true);
      }
      if (targets) aim(event, this, this);
      event.eventPhase = 2;
      if (!event._stop) invoke(this, event, true);
      if (!event._stop) invoke(this, event, false);
      if (event.bubbles) {
        event.eventPhase = 3;
        for (let i = 1; i < path.length && !event._stop; i++) {
          if (targets) aim(event, path[i], targets[i]);
          invoke(path[i], event, false);
        }
      }
      event._stop = event._stopNow = false;
      event.eventPhase = 0;
      event.currentTarget = null;
      if (targets) event.target = targets.at(-1);
      return !event.defaultPrevented;
    }
  }

  // Set once the page has a shadow tree.
  let shadows = false;
  function shadowPath(from, event) {
    const { slotOf } = chunk("elements");
    const [path, targets] = [[], []];
    let target = from;
    let node = from;
    while (node) {
      path.push(node);
      targets.push(target);
      const host = F.shadowHost(node.__h);
      if (host) {
        if (!event.composed) break;
        // Outside, the host stands for all there is in its shadow tree.
        if (target.getRootNode() === node) target = wrap(host);
        node = wrap(host);
      } else node = slotOf(node) ?? node.parentNode;
    }
    targets.push(target);
    return [path, targets];
  }
  // `node` must not learn of an element in a shadow tree it is not in.
  function aim(event, node, target) {
    event.target = target;
    event.eventPhase = target === node ? 2 : event.eventPhase === 2 ? 3 : event.eventPhase;
  }
  // `el`, or the host that stands for it, if it is in the tree of `root`.
  function within(el, root) {
    while (el) {
      const own = el.getRootNode();
      if (own === root) return el;
      el = own ? wrap(F.shadowHost(own.__h)) : null;
    }
    return null;
  }

  // Set by inspector.js, which wants the error itself.
  let onError = null;
  function reportError(e) {
    if (host) return host.failed(e);
    if (onError) return onError(e);
    F.console("error", e && e.stack ? `${e}\n${e.stack}` : String(e));
  }

  // ---------------------------------------------------------------- nodes
  const wrappers = new Map();
  const FRAGMENT_TAG = "headless-chicken-fragment";

  function wrap(h) {
    if (!h) return null;
    let n = wrappers.get(h);
    if (n) return n;
    const kind = F.kind(h);
    let C = kind === 11 ? DocumentFragment : Node;
    if (kind === 1) {
      C = ELEMENT_CLASSES[F.tag(h)] ?? HTMLElement;
    } else if (kind === 3) C = Text;
    else if (kind === 8) C = Comment;
    else if (kind === 9) C = Document;
    return made(h, C);
  }
  // Used again for every node, and without a prototype to search.
  const HANDLE = { __proto__: null, value: 0 };
  function made(h, C) {
    const n = Object.create(C.prototype);
    HANDLE.value = h;
    Object.defineProperty(n, "__h", HANDLE);
    wrappers.set(h, n);
    return n;
  }
  const handle = (n) => {
    if (n && typeof n === "object" && n.__h) return n.__h;
    throw new TypeError("Argument is not a Node");
  };
  const toNode = (v) => (v instanceof Node ? v : document.createTextNode(String(v)));

  class Node extends EventTarget {
    get nodeType() {
      return F.kind(this.__h);
    }
    get nodeName() {
      return "#node";
    }
    get ownerDocument() {
      return document;
    }
    get parentNode() {
      return wrap(F.parent(this.__h));
    }
    get parentElement() {
      const p = this.parentNode;
      return p instanceof Element ? p : null;
    }
    get childNodes() {
      return nodeList(F.children(this.__h).map(wrap));
    }
    get firstChild() {
      return wrap(F.near(this.__h, 0));
    }
    get lastChild() {
      return wrap(F.near(this.__h, 1));
    }
    get nextSibling() {
      return wrap(F.near(this.__h, 2));
    }
    get previousSibling() {
      return wrap(F.near(this.__h, 3));
    }
    get isConnected() {
      return F.connected(this.__h) || (detached && this.getRootNode() instanceof DetachedDocument);
    }
    get textContent() {
      return F.text(this.__h);
    }
    set textContent(v) {
      F.setText(this.__h, v == null ? "" : String(v));
    }
    get nodeValue() {
      return null;
    }
    hasChildNodes() {
      return F.children(this.__h).length > 0;
    }
    contains(other) {
      for (let n = other; n; n = n.parentNode) if (n === this) return true;
      return false;
    }
    appendChild(child) {
      return this.insertBefore(child, null);
    }
    insertBefore(child, ref) {
      if (child instanceof DocumentFragment) {
        if (F.shadowHost(child.__h)) throw new DOMException("A shadow root cannot be moved", "HierarchyRequestError");
        for (const c of child.childNodes) this.insertBefore(c, ref);
        return child;
      }
      if (!F.insert(this.__h, handle(child), ref ? handle(ref) : 0)) {
        throw new DOMException("The node cannot be inserted here", "HierarchyRequestError");
      }
      if (shadows) chunk("elements").slotsMayChange(this.__h);
      if (frames) frames = chunk("elements").checkFrames();
      return child;
    }
    removeChild(child) {
      if (child.parentNode !== this) throw new DOMException("The node is not a child of this node", "NotFoundError");
      child.remove();
      return child;
    }
    replaceChild(newChild, oldChild) {
      this.insertBefore(newChild, oldChild);
      return this.removeChild(oldChild);
    }
    cloneNode(deep = false) {
      return wrap(F.clone(this.__h, !!deep));
    }
    isEqualNode(other) {
      return !!other && this.nodeType === other.nodeType && this.outerHTML === other.outerHTML;
    }
    compareDocumentPosition(other) {
      if (other === this) return 0;
      const path = (h) => {
        const out = [];
        for (; h; h = F.parent(h)) out.unshift(h);
        return out;
      };
      const [a, b] = [path(this.__h), path(handle(other))];
      if (a[0] !== b[0]) return 1 | 32 | (a[0] < b[0] ? 4 : 2);
      let i = 0;
      while (i < a.length && a[i] === b[i]) i++;
      if (i === a.length) return 16 | 4; // `other` is inside this node
      if (i === b.length) return 8 | 2;
      const siblings = F.children(a[i - 1]);
      return siblings.indexOf(a[i]) < siblings.indexOf(b[i]) ? 4 : 2;
    }
    isSameNode(other) {
      return this === other;
    }
    getRootNode(options) {
      let n = this;
      for (;;) {
        while (n.parentNode) n = n.parentNode;
        const host = options?.composed && F.shadowHost(n.__h);
        if (!host) return n;
        n = wrap(host);
      }
    }
    get assignedSlot() {
      return shadows ? chunk("elements").slotOf(this, true) : null;
    }
    normalize() {
      const todo = [this];
      while (todo.length) {
        let last = null;
        for (const child of todo.pop().childNodes) {
          if (child.nodeType !== 3) {
            last = null;
            todo.push(child);
          } else if (last || !child.data) {
            if (last) last.data += child.data;
            child.remove();
          } else last = child;
        }
      }
    }
  }
  // Set while frames or links wait to be put into the page.
  let frames = 0;
  // Set once there are documents besides the page.
  let detached = false;
  for (const [k, v] of Object.entries({ ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11, DOCUMENT_POSITION_DISCONNECTED: 1, DOCUMENT_POSITION_PRECEDING: 2, DOCUMENT_POSITION_FOLLOWING: 4, DOCUMENT_POSITION_CONTAINS: 8, DOCUMENT_POSITION_CONTAINED_BY: 16 })) {
    Node[k] = v;
    Node.prototype[k] = v;
  }

  // Shared by elements, documents and fragments.
  const ParentNodeMixin = {
    get children() {
      return nodeList(this.childNodes.filter((n) => n instanceof Element));
    },
    get childElementCount() {
      return this.children.length;
    },
    get firstElementChild() {
      return this.children[0] ?? null;
    },
    get lastElementChild() {
      const c = this.children;
      return c[c.length - 1] ?? null;
    },
    querySelector(sel) {
      return wrap(F.query(this.__h, selectorOf(sel), true)[0] ?? 0);
    },
    querySelectorAll(sel) {
      return nodeList(F.query(this.__h, selectorOf(sel), false).map(wrap));
    },
    getElementsByTagName(tag) {
      return nodeList(F.query(this.__h, tag === "*" ? "*" : String(tag), false).map(wrap));
    },
    getElementsByClassName(names) {
      const sel = String(names).trim().split(/\s+/).filter(Boolean).map((c) => "." + cssEscape(c)).join("");
      return sel ? nodeList(F.query(this.__h, sel, false).map(wrap)) : nodeList([]);
    },
    append(...nodes) {
      for (const n of nodes) this.appendChild(toNode(n));
    },
    prepend(...nodes) {
      const first = this.firstChild;
      for (const n of nodes) this.insertBefore(toNode(n), first);
    },
    replaceChildren(...nodes) {
      for (const c of this.childNodes) F.detach(c.__h);
      this.append(...nodes);
    },
  };
  // Puts nodes in front of `next`, or of what follows if it is one of them.
  const put = (parent, nodes, next) => {
    nodes = nodes.map(toNode);
    while (next && nodes.includes(next)) next = next.nextSibling;
    for (const n of nodes) parent.insertBefore(n, next);
    return nodes;
  };
  const ChildNodeMixin = {
    before(...nodes) {
      const parent = this.parentNode;
      if (parent) put(parent, nodes, this);
    },
    after(...nodes) {
      const parent = this.parentNode;
      if (parent) put(parent, nodes, this.nextSibling);
    },
    replaceWith(...nodes) {
      const parent = this.parentNode;
      if (parent && !put(parent, nodes, this.nextSibling).includes(this)) this.remove();
    },
  };
  const mixin = (C, m) => Object.defineProperties(C.prototype, Object.getOwnPropertyDescriptors(m));

  function itemOf(i) {
    return this[i] ?? null;
  }
  function nodeList(arr) {
    arr.item = itemOf;
    return arr;
  }
  function cssEscape(s) {
    return String(s).replace(/([^a-zA-Z0-9_ -￿-])/g, "\\$1");
  }

  class CharacterData extends Node {
    get nodeType() {
      return this instanceof Text ? 3 : F.kind(this.__h);
    }
    get data() {
      return F.text(this.__h);
    }
    set data(v) {
      F.setText(this.__h, String(v));
    }
    get nodeValue() {
      return this.data;
    }
    set nodeValue(v) {
      this.data = v;
    }
    get length() {
      return this.data.length;
    }
    remove() {
      const parent = shadows && F.parent(this.__h);
      F.detach(this.__h);
      if (parent) chunk("elements").slotsMayChange(parent);
    }
    substringData(from, count) {
      const { data } = this;
      if (from >>> 0 > data.length) throw new DOMException("The offset is larger than the text", "IndexSizeError");
      return data.slice(from >>> 0, (from >>> 0) + (count >>> 0));
    }
    replaceData(from, count, text) {
      const { data } = this;
      const old = this.substringData(from, count);
      this.data = data.slice(0, from >>> 0) + text + data.slice((from >>> 0) + old.length);
    }
    appendData(text) {
      this.data += text;
    }
    insertData(from, text) {
      this.replaceData(from, 0, text);
    }
    deleteData(from, count) {
      this.replaceData(from, count, "");
    }
  }
  mixin(CharacterData, ChildNodeMixin);
  class Text extends CharacterData {
    get nodeName() {
      return "#text";
    }
    splitText(from) {
      const rest = document.createTextNode(this.substringData(from, this.length));
      this.after(rest);
      this.data = this.data.slice(0, from >>> 0);
      return rest;
    }
    get wholeText() {
      return this.data;
    }
  }
  class Comment extends CharacterData {
    get nodeName() {
      return "#comment";
    }
  }

  // ------------------------------------------------------------- elements
  const attrCache = new WeakMap();

  // The words of an attribute. `known` are those `supports` says yes to.
  function tokenList(el, name, known) {
    const read = () => (el.getAttribute(name) ?? "").split(/\s+/).filter(Boolean);
    const write = (list) => el.setAttribute(name, list.join(" "));
    return {
      get length() {
        return read().length;
      },
      get value() {
        return el.getAttribute(name) ?? "";
      },
      set value(text) {
        el.setAttribute(name, text);
      },
      item: (i) => read()[i] ?? null,
      contains: (c) => read().includes(c),
      add: (...cs) => {
        const l = read();
        for (const c of cs) if (!l.includes(c)) l.push(c);
        write(l);
      },
      remove: (...cs) => write(read().filter((c) => !cs.includes(c))),
      toggle: (c, force) => {
        const has = read().includes(c);
        const want = force === undefined ? !has : !!force;
        if (want && !has) write([...read(), c]);
        if (!want && has) write(read().filter((x) => x !== c));
        return want;
      },
      replace: (a, b) => {
        const l = read();
        const i = l.indexOf(a);
        if (i < 0) return false;
        l[i] = b;
        write(l);
        return true;
      },
      supports: (token) => {
        if (!known) throw new TypeError(`${name} has no list of supported tokens`);
        return known.includes(String(token).toLowerCase());
      },
      forEach: (fn) => read().forEach(fn),
      [Symbol.iterator]: () => read()[Symbol.iterator](),
      toString: () => el.getAttribute(name) ?? "",
    };
  }

  // Adds a property with the words of an attribute to a kind of element.
  const reflectTokens = (C, prop, name, known) => {
    Object.defineProperty(C.prototype, prop, {
      get() {
        return cached(this, prop, (el) => tokenList(el, name, known));
      },
      set(text) {
        this.setAttribute(name, text);
      },
      enumerable: true,
      configurable: true,
    });
  };

  function parseStyle(text) {
    const out = new Map();
    for (const decl of (text ?? "").split(";")) {
      const i = decl.indexOf(":");
      if (i > 0) out.set(decl.slice(0, i).trim().toLowerCase(), decl.slice(i + 1).trim());
    }
    return out;
  }
  function styleObject(el) {
    const read = () => parseStyle(el.getAttribute("style"));
    const write = (m) => {
      const text = [...m].map(([k, v]) => `${k}: ${v}`).join("; ");
      if (text) el.setAttribute("style", text);
      else el.removeAttribute("style");
    };
    const api = {
      getPropertyValue: (p) => read().get(String(p).toLowerCase()) ?? "",
      setProperty: (p, v) => {
        const m = read();
        if (v === null || v === "") m.delete(String(p).toLowerCase());
        else m.set(String(p).toLowerCase(), String(v));
        write(m);
      },
      removeProperty: (p) => {
        const m = read();
        const old = m.get(p) ?? "";
        m.delete(p);
        write(m);
        return old;
      },
      item: (i) => [...read().keys()][i] ?? "",
    };
    return new Proxy(api, {
      get(t, k) {
        if (k in t) return t[k];
        if (k === "cssText") return el.getAttribute("style") ?? "";
        if (k === "length") return read().size;
        if (typeof k !== "string") return undefined;
        return read().get(kebab(k)) ?? "";
      },
      set(t, k, v) {
        if (k === "cssText") el.setAttribute("style", String(v));
        else t.setProperty(kebab(String(k)), v);
        return true;
      },
    });
  }
  function dataset(el) {
    return new Proxy(
      {},
      {
        get: (_, k) => (typeof k === "string" ? (el.getAttribute("data-" + kebab(k)) ?? undefined) : undefined),
        set: (_, k, v) => (el.setAttribute("data-" + kebab(String(k)), String(v)), true),
        deleteProperty: (_, k) => (el.removeAttribute("data-" + kebab(String(k))), true),
        has: (_, k) => el.hasAttribute("data-" + kebab(String(k))),
        ownKeys: () => el.getAttributeNames().filter((n) => n.startsWith("data-")).map((n) => camel(n.slice(5))),
        getOwnPropertyDescriptor: (_, k) => {
          const v = el.getAttribute("data-" + kebab(String(k)));
          return v === null ? undefined : { value: v, enumerable: true, configurable: true, writable: true };
        },
      },
    );
  }
  const attrNode = (el, name) => ({
    name,
    localName: name,
    nodeName: name,
    nodeType: 2,
    specified: true,
    namespaceURI: null,
    ownerElement: el,
    get value() {
      return el.getAttribute(name) ?? "";
    },
    set value(v) {
      el.setAttribute(name, v);
    },
    get nodeValue() {
      return this.value;
    },
  });
  // Live, like `NamedNodeMap`: frameworks remove attributes until it is empty.
  function attributeMap(el) {
    const at = (i) => {
      const name = el.getAttributeNames()[i];
      return name === undefined ? undefined : attrNode(el, name);
    };
    const api = {
      item: (i) => at(i) ?? null,
      getNamedItem: (n) => el.getAttributeNode(n),
      setNamedItem: (a) => el.setAttributeNode(a),
      removeNamedItem: (n) => el.removeAttribute(n),
      *[Symbol.iterator]() {
        for (const name of el.getAttributeNames()) yield attrNode(el, name);
      },
    };
    return new Proxy(api, {
      get(t, k) {
        if (k === "length") return el.getAttributeNames().length;
        if (typeof k === "string" && /^\d+$/.test(k)) return at(Number(k));
        return k in t ? t[k] : typeof k === "string" ? (el.getAttributeNode(k) ?? undefined) : undefined;
      },
      has: (t, k) => k in t || k === "length" || (typeof k === "string" && (/^\d+$/.test(k) ? Number(k) < el.getAttributeNames().length : el.hasAttribute(k))),
    });
  }
  function cached(el, key, make) {
    let c = attrCache.get(el);
    if (!c) attrCache.set(el, (c = {}));
    return c[key] ?? (c[key] = make(el));
  }

  const HTML_NS = "http://www.w3.org/1999/xhtml";
  const SVG_NS = "http://www.w3.org/2000/svg";
  const MATH_NS = "http://www.w3.org/1998/Math/MathML";
  // Only for elements made by `createElementNS`; parsed ones are looked up.
  const namespaces = new WeakMap();

  // The common handler properties exist (as null) on every node: libraries test for
  // support with `"oninput" in document`.
  const handlers = new WeakMap();
  for (const type of (
    "blur change click error focus input invalid keydown keyup load mousedown mouseup paste pointerdown pointerup reset scroll submit"
  ).split(" ")) {
    Object.defineProperty(Node.prototype, "on" + type, {
      get() {
        const own = handlers.get(this);
        return own && type in own ? own[type] : inlineHandler(this, type);
      },
      set(fn) {
        let own = handlers.get(this);
        if (!own) handlers.set(this, (own = Object.create(null)));
        own[type] = typeof fn === "function" ? fn : null;
      },
      configurable: true,
      enumerable: true,
    });
  }

  class Element extends Node {
    get nodeType() {
      return 1;
    }
    get nodeName() {
      return this.tagName;
    }
    get tagName() {
      return (F.tag(this.__h) ?? "").toUpperCase();
    }
    get localName() {
      return F.tag(this.__h) ?? "";
    }
    get namespaceURI() {
      const made = namespaces.get(this);
      if (made) return made;
      const tag = this.localName;
      if (tag === "math") return MATH_NS;
      return tag === "svg" || (tag !== "foreignobject" && this.parentElement?.closest("svg,foreignobject")?.localName === "svg") ? SVG_NS : HTML_NS;
    }
    get id() {
      return this.getAttribute("id") ?? "";
    }
    set id(v) {
      this.setAttribute("id", v);
    }
    get className() {
      return this.getAttribute("class") ?? "";
    }
    set className(v) {
      this.setAttribute("class", v);
    }
    get classList() {
      return cached(this, "classList", (el) => tokenList(el, "class"));
    }
    get style() {
      return cached(this, "style", styleObject);
    }
    get dataset() {
      return cached(this, "dataset", dataset);
    }
    get attributes() {
      return cached(this, "attributes", attributeMap);
    }
    getAttributeNode(n) {
      return this.hasAttribute(n) ? attrNode(this, String(n).toLowerCase()) : null;
    }
    setAttributeNode(attr) {
      this.setAttribute(attr.name, attr.value);
      return null;
    }
    removeAttributeNode(attr) {
      this.removeAttribute(attr.name);
      return attr;
    }
    removeAttributeNS(_, n) {
      this.removeAttribute(n);
    }
    hasAttributeNS(_, n) {
      return this.hasAttribute(n);
    }
    getAttribute(n) {
      return F.attr(this.__h, String(n)) ?? null;
    }
    getAttributeNames() {
      return F.attrNames(this.__h);
    }
    setAttribute(n, v) {
      F.setAttr(this.__h, String(n), String(v));
    }
    removeAttribute(n) {
      F.removeAttr(this.__h, String(n));
    }
    hasAttribute(n) {
      return F.attr(this.__h, String(n)) !== undefined && F.attr(this.__h, String(n)) !== null;
    }
    hasAttributes() {
      return this.getAttributeNames().length > 0;
    }
    toggleAttribute(n, force) {
      const has = this.hasAttribute(n);
      const want = force === undefined ? !has : !!force;
      if (want && !has) this.setAttribute(n, "");
      if (!want && has) this.removeAttribute(n);
      return want;
    }
    getAttributeNS(_, n) {
      return this.getAttribute(n);
    }
    setAttributeNS(_, n, v) {
      this.setAttribute(n, v);
    }
    get innerHTML() {
      return F.innerHTML(this.__h);
    }
    set innerHTML(v) {
      F.setInnerHTML(this.__h, String(v ?? ""));
    }
    get outerHTML() {
      return F.outerHTML(this.__h);
    }
    set outerHTML(v) {
      const p = this.parentNode;
      if (!p) return;
      const tmp = document.createElement("div");
      tmp.innerHTML = String(v);
      for (const c of tmp.childNodes) p.insertBefore(c, this);
      this.remove();
    }
    get innerText() {
      return chunk("view").innerText(this);
    }
    set innerText(v) {
      this.textContent = v;
    }
    get outerText() {
      return this.innerText;
    }
    get nextElementSibling() {
      let n = this.nextSibling;
      while (n && !(n instanceof Element)) n = n.nextSibling;
      return n;
    }
    get previousElementSibling() {
      let n = this.previousSibling;
      while (n && !(n instanceof Element)) n = n.previousSibling;
      return n;
    }
    matches(sel) {
      return F.matches(this.__h, selectorOf(sel));
    }
    webkitMatchesSelector(sel) {
      return this.matches(sel);
    }
    closest(sel) {
      for (let n = this; n instanceof Element; n = n.parentNode) if (n.matches(sel)) return n;
      return null;
    }
    remove() {
      F.detach(this.__h);
    }
    insertAdjacentElement(pos, el) {
      switch (String(pos).toLowerCase()) {
        case "beforebegin":
          this.before(el);
          break;
        case "afterbegin":
          this.prepend(el);
          break;
        case "beforeend":
          this.append(el);
          break;
        case "afterend":
          this.after(el);
          break;
      }
      return el;
    }
    insertAdjacentHTML(pos, html) {
      const tmp = document.createElement("div");
      tmp.innerHTML = String(html);
      const nodes = tmp.childNodes;
      const p = String(pos).toLowerCase();
      if (p === "afterbegin") {
        const first = this.firstChild;
        for (const n of nodes) this.insertBefore(n, first);
      } else if (p === "beforeend") nodes.forEach((n) => this.appendChild(n));
      else if (p === "beforebegin") nodes.forEach((n) => this.before(n));
      else if (p === "afterend") [...nodes].reverse().forEach((n) => this.after(n));
    }
    insertAdjacentText(pos, text) {
      this.insertAdjacentElement(pos, document.createTextNode(text));
    }
    // Everything below asks the layout, which knows nothing of elements that
    // are not shown. See `geometry` in bindings.rs for what is where.
    getBoundingClientRect() {
      const g = F.geometry(this.__h);
      return g ? new DOMRect(g[0], g[1], g[2], g[3]) : new DOMRect();
    }
    getClientRects() {
      const g = F.geometry(this.__h) ?? [];
      const rects = [];
      for (let i = 17; i < g.length; i += 4) rects.push(new DOMRect(g[i], g[i + 1], g[i + 2], g[i + 3]));
      return nodeList(rects);
    }
    get offsetLeft() { return Math.round(F.geometry(this.__h)?.[4] ?? 0); }
    get offsetTop() { return Math.round(F.geometry(this.__h)?.[5] ?? 0); }
    get offsetWidth() { return Math.round(F.geometry(this.__h)?.[6] ?? 0); }
    get offsetHeight() { return Math.round(F.geometry(this.__h)?.[7] ?? 0); }
    get offsetParent() { return wrap(F.geometry(this.__h)?.[16] ?? 0); }
    get clientLeft() { return Math.round(F.geometry(this.__h)?.[8] ?? 0); }
    get clientTop() { return Math.round(F.geometry(this.__h)?.[9] ?? 0); }
    // The root element's client size is the viewport's.
    get clientWidth() { return this.localName === "html" ? window.innerWidth : Math.round(F.geometry(this.__h)?.[10] ?? 0); }
    get clientHeight() { return this.localName === "html" ? window.innerHeight : Math.round(F.geometry(this.__h)?.[11] ?? 0); }
    get scrollWidth() { return Math.round(F.geometry(this.__h)?.[14] ?? 0); }
    get scrollHeight() { return Math.round(F.geometry(this.__h)?.[15] ?? 0); }
    get scrollLeft() { return this.localName === "html" ? window.scrollX : loaded.view ? loaded.view.position(this)[0] : 0; }
    get scrollTop() { return this.localName === "html" ? window.scrollY : loaded.view ? loaded.view.position(this)[1] : 0; }
    set scrollLeft(v) { this.scrollTo({ left: v }); }
    set scrollTop(v) { this.scrollTo({ top: v }); }
    scrollTo(...args) { chunk("view").scrollElement(this, args, false); }
    scroll(...args) { chunk("view").scrollElement(this, args, false); }
    scrollBy(...args) { chunk("view").scrollElement(this, args, true); }
    scrollIntoView(options) { chunk("view").scrollIntoView(this, options); }
    checkVisibility() { return !!F.geometry(this.__h); }
    focus() {
      if (activeElement === this || !isFocusable(this) || !this.isConnected) return;
      const from = activeElement;
      if (from) leaveFocus(from, this);
      activeElement = this;
      this.dispatchEvent(new FocusEvent("focus", { composed: true, relatedTarget: from }));
      this.dispatchEvent(new FocusEvent("focusin", { bubbles: true, composed: true, relatedTarget: from }));
    }
    blur() {
      if (activeElement === this) leaveFocus(this, null);
    }
    click() {
      automation().activate(this);
    }
    attachShadow(init) {
      shadows = true;
      return chunk("elements").attachShadow(this, init);
    }
    get shadowRoot() {
      return F.shadowRoot(this.__h) ? chunk("elements").shadowRoot(this) : null;
    }
    get slot() {
      return this.getAttribute("slot") ?? "";
    }
    set slot(name) {
      this.setAttribute("slot", name);
      if (shadows && this.parentNode) chunk("elements").slotsMayChange(this.parentNode.__h);
    }
    setHTMLUnsafe(html) {
      this.innerHTML = html;
    }
    getHTML() {
      return this.innerHTML;
    }
    animate(frames, options) {
      return new (chunk("webapis").Animation)(this, frames, options);
    }
    getAnimations() {
      return [];
    }
  }
  mixin(Element, ParentNodeMixin);
  mixin(Element, ChildNodeMixin);

  class HTMLElement extends Element {
    // Only custom elements are made with `new`; `wrap` skips constructors.
    constructor() {
      super();
      return chunk("webapis").makeCustom(this, new.target);
    }
    get hidden() {
      return this.hasAttribute("hidden");
    }
    set hidden(v) {
      this.toggleAttribute("hidden", !!v);
    }
    get popover() {
      const kind = this.getAttribute("popover");
      return kind === null || /^(auto|hint|manual)$/.test(kind) ? kind : kind === "" ? "auto" : "manual";
    }
    set popover(v) {
      if (v == null) this.removeAttribute("popover");
      else this.setAttribute("popover", v);
    }
    showPopover() {
      chunk("elements").popover.show(this);
    }
    hidePopover() {
      chunk("elements").popover.hide(this);
    }
    togglePopover(force) {
      return chunk("elements").popover.toggle(this, force);
    }
    get tabIndex() {
      return Number(this.getAttribute("tabindex") ?? -1);
    }
    set tabIndex(v) {
      this.setAttribute("tabindex", String(v));
    }
  }
  const reflect = (C, props) => {
    for (const p of props) {
      Object.defineProperty(C.prototype, p, {
        get() {
          return this.getAttribute(p.toLowerCase()) ?? "";
        },
        set(v) {
          this.setAttribute(p.toLowerCase(), v);
        },
        configurable: true,
      });
    }
  };
  const reflectUrl = (C, props) => {
    for (const p of props) {
      Object.defineProperty(C.prototype, p, {
        get() {
          const raw = this.getAttribute(p);
          return raw === null ? "" : (F.resolve(raw, null) ?? raw);
        },
        set(v) {
          this.setAttribute(p, v);
        },
        configurable: true,
      });
    }
  };
  const reflectBool = (C, props) => {
    for (const p of props) {
      Object.defineProperty(C.prototype, p, {
        get() {
          return this.hasAttribute(p.toLowerCase());
        },
        set(v) {
          this.toggleAttribute(p.toLowerCase(), !!v);
        },
        configurable: true,
      });
    }
  };

  reflect(HTMLElement, ["title", "lang", "dir", "accessKey", "draggable", "contentEditable", "translate"]);

  class HTMLAnchorElement extends HTMLElement {}
  reflectUrl(HTMLAnchorElement, ["href"]);
  reflect(HTMLAnchorElement, ["target", "rel", "download", "hreflang", "type"]);
  reflectTokens(HTMLAnchorElement, "relList", "rel", ["noopener", "noreferrer", "opener"]);
  for (const part of ["protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin"]) {
    Object.defineProperty(HTMLAnchorElement.prototype, part, {
      get() {
        try {
          return new URL(this.href)[part];
        } catch {
          return "";
        }
      },
    });
  }
  class HTMLScriptElement extends HTMLElement {
    get text() {
      return this.textContent;
    }
    set text(v) {
      this.textContent = v;
    }
  }
  reflectUrl(HTMLScriptElement, ["src"]);
  reflect(HTMLScriptElement, ["type", "charset", "crossOrigin"]);
  reflectBool(HTMLScriptElement, ["async", "defer", "noModule"]);
  class HTMLImageElement extends HTMLElement {
    get complete() {
      return chunk("canvas").loadImage(this).done;
    }
    get naturalWidth() {
      return chunk("canvas").loadImage(this).picture?.width ?? 0;
    }
    get naturalHeight() {
      return chunk("canvas").loadImage(this).picture?.height ?? 0;
    }
    get currentSrc() {
      return chunk("canvas").loadImage(this).url;
    }
    get x() {
      return this.getBoundingClientRect().x;
    }
    get y() {
      return this.getBoundingClientRect().y;
    }
    decode() {
      return chunk("canvas").decodeImage(this);
    }
    setAttribute(name, value) {
      super.setAttribute(name, value);
      if (/^src(set)?$/i.test(name)) heeded(this);
    }
    addEventListener(type, ...rest) {
      super.addEventListener(type, ...rest);
      if (type === "load" || type === "error") heeded(this);
    }
  }
  // Whether anything hears an event of an element.
  const listens = (el, type) => typeof el["on" + type] === "function" || !!listenerStore.get(el)?.get(type)?.length;
  // Loads an image if a script waits for it. The others are only loaded for
  // screenshots.
  const heeded = (img) => {
    if (img.hasAttribute("src") || img.hasAttribute("srcset")) chunk("canvas").consider(img);
  };
  // Calls `heard` when a script sets `onload` or `onerror`.
  const hearing = (C, heard) => {
    for (const type of ["load", "error"]) {
      Object.defineProperty(C.prototype, "on" + type, {
        get() {
          const own = this["_on" + type];
          return own === undefined ? inlineHandler(this, type) : own;
        },
        set(fn) {
          Object.defineProperty(this, "_on" + type, { value: fn, configurable: true });
          if (fn) heard(this);
        },
        configurable: true,
      });
    }
  };
  hearing(HTMLImageElement, heeded);
  reflectUrl(HTMLImageElement, ["src"]);
  reflect(HTMLImageElement, ["alt", "srcset", "sizes", "loading", "crossOrigin", "decoding", "fetchPriority"]);
  // As wide and high as shown, or as asked for if it is not shown.
  for (const [side, natural] of [["width", "naturalWidth"], ["height", "naturalHeight"]]) {
    Object.defineProperty(HTMLImageElement.prototype, side, {
      get() {
        const asked = parseInt(this.getAttribute(side) ?? "", 10);
        return asked >= 0 ? asked : this.isConnected ? Math.round(this.getBoundingClientRect()[side]) : this[natural];
      },
      set(v) {
        this.setAttribute(side, String(v));
      },
      configurable: true,
    });
  }
  class HTMLLinkElement extends HTMLElement {
    setAttribute(name, value) {
      super.setAttribute(name, value);
      if (/^(href|rel|onload|onerror)$/i.test(name)) awaited(this);
    }
    addEventListener(type, ...rest) {
      super.addEventListener(type, ...rest);
      if (type === "load" || type === "error") awaited(this);
    }
  }
  // Has a link looked at once it is in the page, if a script waits for it.
  const awaited = (link) => {
    if (listens(link, "load") || listens(link, "error")) frames = chunk("elements").checkFrames(link);
  };
  hearing(HTMLLinkElement, awaited);
  reflectUrl(HTMLLinkElement, ["href"]);
  reflect(HTMLLinkElement, ["rel", "type", "as", "media", "hreflang"]);
  // As in Chromium. A page that hears no often downloads the files itself.
  reflectTokens(HTMLLinkElement, "relList", "rel", [
    "alternate", "canonical", "dns-prefetch", "icon", "manifest", "modulepreload", "next", "preconnect", "prefetch", "preload", "stylesheet",
  ]);
  class HTMLMetaElement extends HTMLElement {}
  reflect(HTMLMetaElement, ["name", "content", "charset"]);

  // Form controls keep their current value as a property, like browsers;
  // the attribute is only the default.
  const values = new WeakMap();
  // Controls whose value or checked state changed since the DOM last
  // showed it; `__headless_chicken_syncForms` copies them into attributes.
  let dirtyControls = null;
  const touch = (el) => (dirtyControls ??= new Set()).add(el);
  const isTick = (el) => /^(checkbox|radio)$/i.test(el.getAttribute("type") ?? "");
  const showTick = (el) => {
    if (el.hasAttribute("checked") !== el.checked) el.toggleAttribute("checked", el.checked);
  };
  // The selector engine reads `:checked` from the attribute.
  function selectorOf(sel) {
    const css = String(sel);
    if (dirtyControls && /:checked/i.test(css)) {
      for (const el of dirtyControls) if (isTick(el)) showTick(el);
    }
    return css;
  }
  class HTMLInputElement extends HTMLElement {
    get value() {
      return values.has(this) ? values.get(this) : (this.getAttribute("value") ?? "");
    }
    set value(v) {
      values.set(this, String(v));
      touch(this);
    }
    get defaultValue() {
      return this.getAttribute("value") ?? "";
    }
    set defaultValue(v) {
      this.setAttribute("value", v);
    }
    get defaultChecked() {
      return this.hasAttribute("checked");
    }
    set defaultChecked(v) {
      this.toggleAttribute("checked", !!v);
    }
    get checked() {
      const c = attrCache.get(this)?.checked;
      return c === undefined ? this.hasAttribute("checked") : c;
    }
    set checked(v) {
      cached(this, "x", () => 0);
      attrCache.get(this).checked = !!v;
      touch(this);
    }
    get form() {
      return this.closest("form");
    }
    select() {}
    setSelectionRange() {}
  }
  reflect(HTMLInputElement, ["name", "placeholder", "autocomplete", "min", "max", "step", "pattern"]);
  reflectBool(HTMLInputElement, ["disabled", "required", "readOnly", "multiple"]);
  class HTMLTextAreaElement extends HTMLElement {
    get value() {
      return values.has(this) ? values.get(this) : this.textContent;
    }
    get defaultValue() {
      return this.textContent;
    }
    set defaultValue(v) {
      this.textContent = v;
    }
    set value(v) {
      values.set(this, String(v));
      touch(this);
    }
    get form() {
      return this.closest("form");
    }
  }
  reflect(HTMLTextAreaElement, ["name", "placeholder"]);
  // Controls have a type even without the attribute; React ignores typing
  // into an input whose type is unknown.
  const typed = (C, get) =>
    Object.defineProperty(C.prototype, "type", {
      get,
      set(v) {
        this.setAttribute("type", v);
      },
      configurable: true,
    });
  const typeAttr = (el, fallback) => (el.getAttribute("type") || fallback).toLowerCase();
  typed(HTMLInputElement, function () { return typeAttr(this, "text"); });
  typed(HTMLTextAreaElement, () => "textarea");
  reflectBool(HTMLTextAreaElement, ["disabled", "required", "readOnly"]);
  class HTMLOptionElement extends HTMLElement {
    get value() {
      return this.getAttribute("value") ?? this.textContent;
    }
    set value(v) {
      this.setAttribute("value", v);
    }
    get text() {
      return this.textContent;
    }
    get defaultSelected() {
      return this.selected;
    }
    set defaultSelected(v) {
      this.selected = v;
    }
    get selected() {
      return this.hasAttribute("selected");
    }
    set selected(v) {
      this.toggleAttribute("selected", !!v);
    }
  }
  class HTMLSelectElement extends HTMLElement {
    get options() {
      return nodeList(this.querySelectorAll("option"));
    }
    get selectedIndex() {
      const opts = this.options;
      const i = opts.findIndex((o) => o.selected);
      return i >= 0 ? i : opts.length ? 0 : -1;
    }
    set selectedIndex(i) {
      this.options.forEach((o, j) => (o.selected = j === i));
    }
    get value() {
      return this.options[this.selectedIndex]?.value ?? "";
    }
    set value(v) {
      this.options.forEach((o) => (o.selected = o.value === String(v)));
    }
    get form() {
      return this.closest("form");
    }
  }
  reflect(HTMLSelectElement, ["name"]);
  typed(HTMLSelectElement, function () { return this.hasAttribute("multiple") ? "select-multiple" : "select-one"; });
  reflectBool(HTMLSelectElement, ["disabled", "required", "multiple"]);
  class HTMLButtonElement extends HTMLElement {
    get form() {
      return this.closest("form");
    }
  }
  reflect(HTMLButtonElement, ["name", "value"]);
  typed(HTMLButtonElement, function () { return typeAttr(this, "submit"); });
  reflectBool(HTMLButtonElement, ["disabled"]);
  class HTMLFormElement extends HTMLElement {
    get elements() {
      return nodeList(this.querySelectorAll("input,select,textarea,button"));
    }
    get length() {
      return this.elements.length;
    }
    submit() {
      automation().submitForm(this, null, false);
    }
    requestSubmit(submitter) {
      automation().submitForm(this, submitter ?? null, true);
    }
    reset() {}
    checkValidity() {
      return true;
    }
    reportValidity() {
      return true;
    }
  }
  reflect(HTMLFormElement, ["action", "method", "name", "target", "enctype"]);
  class HTMLTemplateElement extends HTMLElement {
    get content() {
      return wrap(F.templateContent(this.__h));
    }
  }
  class HTMLDialogElement extends HTMLElement {
    show() {
      chunk("elements").dialog.show(this, false);
    }
    showModal() {
      chunk("elements").dialog.show(this, true);
    }
    close(value) {
      chunk("elements").dialog.close(this, value);
    }
    requestClose(value) {
      if (this.open && this.dispatchEvent(new Event("cancel", { cancelable: true }))) this.close(value);
    }
    get returnValue() {
      return chunk("elements").dialog.value(this);
    }
    set returnValue(v) {
      chunk("elements").dialog.setValue(this, v);
    }
  }
  reflectBool(HTMLDialogElement, ["open"]);
  class HTMLDetailsElement extends HTMLElement {
    get open() {
      return this.hasAttribute("open");
    }
    set open(v) {
      if (this.open === !!v) return;
      this.toggleAttribute("open", !!v);
      chunk("elements").opened(this, !!v);
    }
  }
  reflect(HTMLDetailsElement, ["name"]);
  class HTMLSlotElement extends HTMLElement {
    assignedNodes(options) {
      return chunk("elements").assigned(this, options);
    }
    assignedElements(options) {
      return this.assignedNodes(options).filter((n) => n instanceof Element);
    }
  }
  reflect(HTMLSlotElement, ["name"]);
  class HTMLStyleElement extends HTMLElement {
    get sheet() {
      return cached(this, "sheet", (el) => new (chunk("webapis").CSSStyleSheet)({}, el));
    }
  }
  reflect(HTMLStyleElement, ["media", "type"]);
  class HTMLIFrameElement extends HTMLElement {
    get contentWindow() {
      return this.isConnected ? chunk("elements").frame(this).window : null;
    }
    get contentDocument() {
      if (!this.isConnected) return null;
      const { document, foreign } = chunk("elements").frame(this);
      return foreign ? null : document;
    }
    setAttribute(name, value) {
      super.setAttribute(name, value);
      if (/^src(doc)?$/i.test(name)) frames = chunk("elements").checkFrames(this);
    }
    get src() {
      const raw = this.getAttribute("src");
      return raw === null ? "" : (F.resolve(raw, null) ?? raw);
    }
    set src(v) {
      this.setAttribute("src", v);
    }
  }
  reflect(HTMLIFrameElement, ["srcdoc", "name", "width", "height", "allow", "loading"]);
  class HTMLCanvasElement extends HTMLElement {
    getContext(type, attributes) {
      return chunk("canvas").getContext(this, String(type), attributes);
    }
    toDataURL(type, quality) {
      return chunk("canvas").toDataURL(this, type, quality);
    }
    toBlob(done, type, quality) {
      chunk("canvas").toBlob(this, done, type, quality);
    }
    transferControlToOffscreen() {
      return chunk("canvas").offscreen(this);
    }
    captureStream() {
      return { getTracks: () => [], getVideoTracks: () => [], getAudioTracks: () => [] };
    }
    setAttribute(name, value) {
      super.setAttribute(name, value);
      if (loaded.canvas && /^(width|height)$/i.test(name)) chunk("canvas").resized(this);
    }
  }
  for (const [side, usual] of [["width", 300], ["height", 150]]) {
    Object.defineProperty(HTMLCanvasElement.prototype, side, {
      get() {
        const n = parseInt(this.getAttribute(side) ?? "", 10);
        return n >= 0 ? n : usual;
      },
      set(v) {
        this.setAttribute(side, String(Math.max(0, Math.trunc(v) || 0)));
      },
      configurable: true,
    });
  }
  class HTMLMediaElement extends HTMLElement {
    play() {
      return Promise.resolve();
    }
    pause() {}
    load() {}
    canPlayType() {
      return "";
    }
    get textTracks() {
      const tracks = [...this.querySelectorAll("track")].map((el) => el.track);
      return Object.assign(cached(this, "textTracks", () => Object.assign([], noopListenerTarget)), { length: 0 }, tracks);
    }
  }
  // Nothing is ever played: these are what a player starts with.
  for (const [name, value] of Object.entries({ currentTime: 0, duration: NaN, paused: true, ended: false, seeking: false, volume: 1, playbackRate: 1, readyState: 0, networkState: 0, error: null })) {
    Object.defineProperty(HTMLMediaElement.prototype, name, {
      get() {
        return this["_" + name] ?? value;
      },
      set(v) {
        if (/^(currentTime|volume|playbackRate)$/.test(name)) Object.defineProperty(this, "_" + name, { value: +v, configurable: true });
      },
      enumerable: true,
      configurable: true,
    });
  }
  reflectUrl(HTMLMediaElement, ["src", "poster"]);
  reflect(HTMLMediaElement, ["preload"]);
  reflectBool(HTMLMediaElement, ["autoplay", "controls", "loop", "muted", "playsInline"]);
  // Subtitles, which are never loaded.
  class HTMLTrackElement extends HTMLElement {
    get track() {
      const { kind, label, srclang: language, id } = this;
      return cached(this, "track", () => Object.assign(new EventTarget(), { kind, label, language, id, mode: "disabled", cues: null, activeCues: null }));
    }
  }
  reflectUrl(HTMLTrackElement, ["src"]);
  reflect(HTMLTrackElement, ["kind", "label", "srclang"]);
  reflectBool(HTMLTrackElement, ["default"]);

  class SVGElement extends Element {
    get ownerSVGElement() {
      return this.parentElement?.closest("svg") ?? null;
    }
  }
  class SVGSVGElement extends SVGElement {}
  class MathMLElement extends Element {}

  // Only the root: SVG children wrap as HTMLElement. A table entry per
  // SVG tag, or a regex test per element, costs every page time.
  const ELEMENT_CLASSES = {
    __proto__: null,
    svg: SVGSVGElement,
    math: MathMLElement,
    a: HTMLAnchorElement,
    script: HTMLScriptElement,
    img: HTMLImageElement,
    link: HTMLLinkElement,
    meta: HTMLMetaElement,
    input: HTMLInputElement,
    textarea: HTMLTextAreaElement,
    select: HTMLSelectElement,
    option: HTMLOptionElement,
    button: HTMLButtonElement,
    form: HTMLFormElement,
    template: HTMLTemplateElement,
    iframe: HTMLIFrameElement,
    dialog: HTMLDialogElement,
    details: HTMLDetailsElement,
    slot: HTMLSlotElement,
    style: HTMLStyleElement,
    canvas: HTMLCanvasElement,
    video: HTMLMediaElement,
    audio: HTMLMediaElement,
    track: HTMLTrackElement,
  };

  class DocumentFragment extends Node {
    get nodeName() {
      return "#document-fragment";
    }
    get nodeType() {
      return 11;
    }
    getElementById(id) {
      return this.querySelector("#" + cssEscape(id));
    }
  }
  mixin(DocumentFragment, ParentNodeMixin);

  // ------------------------------------------------------------- document
  let activeElement = null;
  function isFocusable(el) {
    if (/^(input|select|textarea|button)$/.test(el.localName)) return !el.hasAttribute("disabled");
    if (el.localName === "a" || el.localName === "area") return el.hasAttribute("href") || el.hasAttribute("tabindex");
    if (el.localName === "summary" || el.localName === "iframe" || el.hasAttribute("tabindex")) return true;
    const editable = el.getAttribute("contenteditable");
    return editable !== null && editable !== "false";
  }
  function leaveFocus(el, relatedTarget) {
    activeElement = null;
    if (!el.isConnected) return;
    el.dispatchEvent(new FocusEvent("blur", { composed: true, relatedTarget }));
    el.dispatchEvent(new FocusEvent("focusout", { bubbles: true, composed: true, relatedTarget }));
  }
  let readyState = "loading";
  let currentScript = null;
  // Only used without a network that keeps cookies.
  const cookieJar = new Map();

  ELEMENT_CLASSES[FRAGMENT_TAG] = DocumentFragment;

  class Document extends Node {
    get nodeName() {
      return "#document";
    }
    get documentElement() {
      return wrap(F.special("html"));
    }
    get head() {
      return wrap(F.special("head"));
    }
    get body() {
      return wrap(F.special("body"));
    }
    get title() {
      return (this.querySelector("title")?.textContent ?? "").trim().replace(/\s+/g, " ");
    }
    set title(v) {
      let t = this.querySelector("title");
      if (!t) {
        t = this.createElement("title");
        this.head?.appendChild(t);
      }
      t.textContent = v;
    }
    get readyState() {
      return readyState;
    }
    get currentScript() {
      return currentScript;
    }
    elementFromPoint(x, y) {
      return wrap(F.elementAt(+x, +y));
    }
    elementsFromPoint(x, y) {
      const found = [];
      for (let el = this.elementFromPoint(x, y); el; el = el.parentElement) found.push(el);
      return found;
    }
    get scrollingElement() {
      return this.documentElement;
    }
    get activeElement() {
      return within(activeElement, this) ?? this.body;
    }
    get defaultView() {
      return window;
    }
    get location() {
      return location;
    }
    set location(v) {
      location.href = v;
    }
    get URL() {
      return location.href;
    }
    get documentURI() {
      return location.href;
    }
    get baseURI() {
      return location.href;
    }
    get domain() {
      return location.hostname;
    }
    get referrer() {
      return "";
    }
    get characterSet() {
      return "UTF-8";
    }
    get contentType() {
      return "text/html";
    }
    get compatMode() {
      return "CSS1Compat";
    }
    get hidden() {
      return false;
    }
    get visibilityState() {
      return "visible";
    }
    get cookie() {
      return F.cookies() ?? [...cookieJar].map(([k, v]) => `${k}=${v}`).join("; ");
    }
    set cookie(v) {
      if (F.setCookie(String(v))) return;
      const [pair] = String(v).split(";");
      const i = pair.indexOf("=");
      if (i > 0) cookieJar.set(pair.slice(0, i).trim(), pair.slice(i + 1).trim());
    }
    get forms() {
      return this.querySelectorAll("form");
    }
    get images() {
      return this.querySelectorAll("img");
    }
    get links() {
      return this.querySelectorAll("a[href],area[href]");
    }
    get scripts() {
      return this.querySelectorAll("script");
    }
    createElement(tag) {
      const h = F.create((tag = String(tag)));
      return made(h, ELEMENT_CLASSES[tag] ?? ELEMENT_CLASSES[tag.toLowerCase()] ?? HTMLElement);
    }
    createElementNS(ns, tag) {
      const el = this.createElement(tag);
      if (ns && ns !== HTML_NS) namespaces.set(el, ns);
      return el;
    }
    get timeline() {
      return { currentTime: performance.now() };
    }
    createTextNode(text) {
      return made(F.createText(String(text)), Text);
    }
    createComment(text) {
      return wrap(F.createComment(String(text)));
    }
    createDocumentFragment() {
      return wrap(F.create(FRAGMENT_TAG));
    }
    createEvent() {
      const e = new Event("");
      e.initEvent = (type, bubbles, cancelable) => Object.assign(e, { type, bubbles: !!bubbles, cancelable: !!cancelable });
      e.initCustomEvent = (type, bubbles, cancelable, detail) => (e.initEvent(type, bubbles, cancelable), (e.detail = detail));
      e.initUIEvent = e.initMouseEvent = e.initCustomEvent;
      return e;
    }
    createRange() {
      return new (chunk("webapis").Range)();
    }
    createTreeWalker(root, whatToShow, filter) {
      return new (chunk("webapis").TreeWalker)(root, whatToShow, filter);
    }
    createNodeIterator(root, whatToShow, filter) {
      return new (chunk("webapis").NodeIterator)(root, whatToShow, filter);
    }
    get doctype() {
      return chunk("webapis").doctype;
    }
    get styleSheets() {
      return nodeList(this.querySelectorAll("style").map((el) => el.sheet));
    }
    getElementById(id) {
      return wrap(F.byId(String(id)));
    }
    getElementsByName(name) {
      return this.querySelectorAll(`[name="${String(name).replace(/"/g, '\\"')}"]`);
    }
    importNode(node, deep) {
      return node.cloneNode(deep);
    }
    adoptNode(node) {
      return node;
    }
    hasFocus() {
      return true;
    }
    write(...html) {
      const target = currentScript?.parentNode ?? this.body ?? this.documentElement;
      if (!target) return;
      const tmp = this.createElement("div");
      tmp.innerHTML = html.join("");
      for (const c of tmp.childNodes) target.insertBefore(c, currentScript?.nextSibling ?? null);
    }
    writeln(...html) {
      this.write(...html, "\n");
    }
    open() {}
    close() {}
    execCommand() {
      return false;
    }
    get fonts() {
      return chunk("webapis").fonts;
    }
    get implementation() {
      return {
        hasFeature: () => true,
        createHTMLDocument: (title) => detachedDocument(`<!doctype html>${title === undefined ? "" : `<title>${String(title).replace(/&/g, "&amp;").replace(/</g, "&lt;")}</title>`}`),
      };
    }
  }
  mixin(Document, ParentNodeMixin);

  // A document of its own, for libraries that parse HTML without touching
  // the page. Its nodes live beside the page until something inserts them.
  class DetachedDocument extends Document {
    get documentElement() {
      return this.children[0] ?? null;
    }
    get head() {
      return this.querySelector("head");
    }
    get body() {
      return this.querySelector("body");
    }
    get activeElement() {
      return this.body;
    }
    get defaultView() {
      return null;
    }
    get nodeType() {
      return 9;
    }
  }
  function detachedDocument(html) {
    detached = true;
    const h = F.parseDocument(html);
    const doc = Object.create(DetachedDocument.prototype);
    Object.defineProperty(doc, "__h", { value: h });
    wrappers.set(h, doc);
    return doc;
  }

  const document = wrap(F.document());

  // ----------------------------------------------------------- URL & co.
  const formEncode = (s) => encodeURIComponent(s.toWellFormed?.() ?? s).replace(/%20/g, "+").replace(/[!'()~]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
  const formDecode = (s) => {
    const text = s.replace(/\+/g, " ");
    if (!text.includes("%")) return text;
    try {
      return decodeURIComponent(text);
    } catch {
      // Not UTF-8, or a lone percent sign: keep what is not an escape.
      return F.decode(unescape(unescape(encodeURIComponent(text)).replace(/%(?![0-9a-f]{2})/gi, "%25")));
    }
  };
  class URLSearchParams {
    constructor(init = "") {
      this._p = [];
      if (typeof init === "string") {
        for (const part of init.replace(/^\?/, "").split("&")) {
          if (!part) continue;
          const i = part.indexOf("=");
          this._p.push(i < 0 ? [formDecode(part), ""] : [formDecode(part.slice(0, i)), formDecode(part.slice(i + 1))]);
        }
      } else if (init && typeof init === "object") {
        const entries = Array.isArray(init) || init[Symbol.iterator] ? init : Object.entries(init);
        for (const [k, v] of entries) this._p.push([String(k), String(v)]);
      }
    }
    get size() {
      return this._p.length;
    }
    get(k) {
      return this._p.find(([n]) => n === k)?.[1] ?? null;
    }
    getAll(k) {
      return this._p.filter(([n]) => n === k).map(([, v]) => v);
    }
    has(k, v) {
      return this._p.some(([n, x]) => n === k && (v === undefined || x === String(v)));
    }
    sort() {
      this._p.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    }
    set(k, v) {
      const i = this._p.findIndex(([n]) => n === k);
      this._p = this._p.filter(([n], j) => n !== k || j === i);
      if (i >= 0) this._p[this._p.findIndex(([n]) => n === k)][1] = String(v);
      else this._p.push([k, String(v)]);
    }
    append(k, v) {
      this._p.push([String(k), String(v)]);
    }
    delete(k) {
      this._p = this._p.filter(([n]) => n !== k);
    }
    forEach(fn) {
      this._p.forEach(([k, v]) => fn(v, k, this));
    }
    entries() {
      return this._p[Symbol.iterator]();
    }
    keys() {
      return this._p.map(([k]) => k)[Symbol.iterator]();
    }
    values() {
      return this._p.map(([, v]) => v)[Symbol.iterator]();
    }
    [Symbol.iterator]() {
      return this.entries();
    }
    toString() {
      return this._p.map(([k, v]) => `${formEncode(k)}=${formEncode(v)}`).join("&");
    }
  }

  const URL_FIELDS = ["href", "protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin", "username", "password"];
  class URL {
    constructor(input, base) {
      const href = F.resolve(String(input), base === undefined ? (F.urlParts(String(input)) ? String(input) : null) : String(base));
      const parts = href === null || href === undefined ? null : F.urlParts(href);
      if (!parts) throw new TypeError(`Invalid URL: ${input}`);
      URL_FIELDS.forEach((f, i) => (this["_" + f] = parts[i]));
    }
    static createObjectURL(blob) {
      return chunk("data").objectUrl(blob);
    }
    static revokeObjectURL(url) {
      loaded.data?.blobs.delete(url);
    }
    static canParse(input, base) {
      try {
        new URL(input, base);
        return true;
      } catch {
        return false;
      }
    }
    get searchParams() {
      const sp = new URLSearchParams(this._search);
      const self = this;
      for (const m of ["set", "append", "delete"]) {
        const orig = sp[m].bind(sp);
        sp[m] = (...a) => {
          orig(...a);
          const q = sp.toString();
          self._rebuild({ search: q ? "?" + q : "" });
        };
      }
      return sp;
    }
    _rebuild(changes) {
      const p = Object.assign({}, ...URL_FIELDS.map((f) => ({ [f]: this["_" + f] })), changes);
      const auth = p.username ? `${p.username}${p.password ? ":" + p.password : ""}@` : "";
      const href = `${p.protocol}//${auth}${p.host}${p.pathname}${p.search}${p.hash}`;
      const parts = F.urlParts(href);
      if (parts) URL_FIELDS.forEach((f, i) => (this["_" + f] = parts[i]));
    }
    toString() {
      return this._href;
    }
    toJSON() {
      return this._href;
    }
  }
  for (const f of URL_FIELDS) {
    Object.defineProperty(URL.prototype, f, {
      get() {
        return this["_" + f];
      },
      set(v) {
        if (f === "href") {
          // `location.href = "/login"` resolves against the document.
          const parts = F.urlParts(this === location ? (F.resolve(String(v), this._href) ?? String(v)) : String(v));
          if (parts) URL_FIELDS.forEach((g, i) => (this["_" + g] = parts[i]));
        } else if (f !== "origin") {
          let val = String(v);
          if (f === "search" && val && !val.startsWith("?")) val = "?" + val;
          if (f === "hash" && val && !val.startsWith("#")) val = "#" + val;
          this._rebuild({ [f]: val });
        }
      },
    });
  }

  const location = new URL(F.baseUrl());
  location.assign = (u) => (location.href = new URL(u, location.href).href);
  location.replace = location.assign;
  location.reload = () => {
    pendingNav = { url: location.href, body: null };
  };
  // The page itself never leaves: link clicks, form submissions and
  // `location` changes are recorded and the caller decides whether to load
  // the next document. `docHref` is the URL of the current document.
  let pendingNav = null;
  let docHref = location.href;
  const stripHash = (u) => {
    const i = u.indexOf("#");
    return i < 0 ? u : u.slice(0, i);
  };

  // ------------------------------------------------------ timers & clock
  let vnow = 0;
  let timerSeq = 0;
  const timers = new Map();
  const realNow = () => F.elapsed();
  // In a worker, what it may use of its page; see realm.js.
  let host = null;
  // The global objects of the page's workers.
  const realms = new Set();
  const now = () => (host ? host.now() : vnow);
  function clearTimer(id) {
    if (host) host.clearTimer(id);
    else timers.delete(id);
  }
  function addTimer(fn, delay, args, repeat) {
    if (typeof fn !== "function") {
      const code = String(fn);
      fn = () => (0, eval)(code);
    }
    const ms = Math.max(0, Number(delay) || 0);
    if (host) return host.addTimer(fn, ms, args, repeat);
    const id = ++timerSeq;
    timers.set(id, { due: vnow + ms, fn, args, every: repeat ? Math.max(1, ms) : 0, seq: id });
    return id;
  }
  // Time until the next frame, which all callbacks asked for before it share.
  // Nobody watches an animation that goes on and on, so it gets fewer frames
  // per second of page time the longer it runs, and hardly any once drawing
  // has taken a good part of the time a page may use.
  let frameAt = -1;
  let frameCount = 0;
  let framesUntil = 0;
  let frameCost = 0;
  function nextFrame() {
    if (frameAt <= vnow) {
      frameCount++;
      frameAt = vnow + (frameCost > 500 ? 2000 : frameCost > 250 ? 500 : frameCount > 80 ? 250 : frameCount > 40 ? 50 : 16);
    }
    return frameAt - vnow;
  }
  function runFrame(fn) {
    const start = realNow();
    try {
      fn(performance.now());
    } finally {
      frameCost += realNow() - start;
    }
  }
  globalThis.__headless_chicken_runNextTimer = (horizon) => {
    if (horizon > 0 && horizon !== framesUntil) {
      framesUntil = horizon;
      frameCount = 0;
      frameCost = 0;
    }
    let bestId = 0;
    let best = null;
    for (const [id, t] of timers) {
      if (!best || t.due < best.due || (t.due === best.due && t.seq < best.seq)) {
        best = t;
        bestId = id;
      }
    }
    if (!best) return 0;
    // A negative horizon runs only what is due already.
    if (best.due > (horizon < 0 ? vnow : horizon)) return 2;
    vnow = Math.max(vnow, best.due);
    if (best.every) {
      best.due = vnow + best.every;
      best.seq = ++timerSeq;
    } else timers.delete(bestId);
    best.fn.apply(globalThis, best.args);
    return 1;
  };

  const performance = {
    timeOrigin: Date.now(),
    now: () => now() + realNow(),
    mark: (...args) => chunk("data").measuring.mark(...args),
    measure: (...args) => chunk("data").measuring.measure(...args),
    getEntries: () => loaded.data?.measuring.getEntries() ?? [],
    getEntriesByType: (type) => loaded.data?.measuring.getEntriesByType(type) ?? [],
    getEntriesByName: (...args) => loaded.data?.measuring.getEntriesByName(...args) ?? [],
    clearMarks: (name) => loaded.data?.measuring.clear("mark", name),
    clearMeasures: (name) => loaded.data?.measuring.clear("measure", name),
    clearResourceTimings() {},
    setResourceTimingBufferSize() {},
    addEventListener() {},
    removeEventListener() {},
    navigation: { type: 0, redirectCount: 0 },
    // One moment for every step: pages subtract these from each other.
    get timing() {
      const at = this.timeOrigin;
      const steps = "navigationStart fetchStart domainLookupStart domainLookupEnd connectStart connectEnd requestStart responseStart responseEnd domLoading domInteractive domContentLoadedEventStart domContentLoadedEventEnd domComplete loadEventStart loadEventEnd";
      return Object.fromEntries(steps.split(" ").map((step) => [step, at]));
    },
  };

  // ------------------------------------------------------------- storage
  class Storage {
    constructor() {
      this._m = new Map();
    }
    get length() {
      return this._m.size;
    }
    key(i) {
      return [...this._m.keys()][i] ?? null;
    }
    getItem(k) {
      return this._m.has(String(k)) ? this._m.get(String(k)) : null;
    }
    setItem(k, v) {
      this._m.set(String(k), String(v));
    }
    removeItem(k) {
      this._m.delete(String(k));
    }
    clear() {
      this._m.clear();
    }
  }

  // ------------------------------------------------------------- base64
  const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  function btoa(input) {
    const s = String(input);
    let out = "";
    for (let i = 0; i < s.length; i += 3) {
      const [a, b, c] = [s.charCodeAt(i), s.charCodeAt(i + 1), s.charCodeAt(i + 2)];
      if (a > 255 || b > 255 || c > 255) throw new Error("InvalidCharacterError");
      const n = (a << 16) | ((b || 0) << 8) | (c || 0);
      out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63] + (isNaN(b) ? "=" : B64[(n >> 6) & 63]) + (isNaN(c) ? "=" : B64[n & 63]);
    }
    return out;
  }
  function atob(input) {
    const s = String(input).replace(/[\s=]/g, "");
    let out = "";
    let buf = 0;
    let bits = 0;
    for (const ch of s) {
      const v = B64.indexOf(ch);
      if (v < 0) throw new Error("InvalidCharacterError");
      buf = (buf << 6) | v;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += String.fromCharCode((buf >> bits) & 255);
      }
    }
    return out;
  }

  // -------------------------------------------------------------- window
  class Observer {
    constructor(cb) {
      this._cb = cb;
    }
    observe() {}
    unobserve() {}
    disconnect() {}
    takeRecords() {
      return [];
    }
  }
  // Nobody scrolls while a page loads, so everything observed counts as on
  // screen: lazy images load and "animate when visible" content appears.
  // Each element is reported once per observer; otherwise the sentinel of an
  // endless list would keep loading pages.
  class IntersectionObserver extends Observer {
    constructor(cb, options = {}) {
      super(cb);
      this.root = options?.root ?? null;
      this.rootMargin = options?.rootMargin ?? "0px";
      this.thresholds = [options?.threshold ?? 0].flat();
      this._seen = new WeakSet();
      this._new = new Set();
    }
    observe(target) {
      if (this._seen.has(target)) return;
      this._seen.add(target);
      if (!this._new.size) addTimer(() => this._report(), 0, [], false);
      this._new.add(target);
    }
    unobserve(target) {
      this._new.delete(target);
    }
    disconnect() {
      this._new.clear();
    }
    _report() {
      const time = performance.now();
      // Few callbacks look at the rectangles, which need a layout.
      const entries = [...this._new].map((target) => ({
        target,
        time,
        isIntersecting: true,
        intersectionRatio: 1,
        get boundingClientRect() { return target.getBoundingClientRect(); },
        get intersectionRect() { return target.getBoundingClientRect(); },
        rootBounds: null,
      }));
      this._new.clear();
      if (entries.length) this._cb(entries, this);
    }
  }
  // Promises rejected without a handler, reported once the jobs that might
  // still handle them have run.
  const rejected = new Map();
  const noopListenerTarget = { addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} };

  const window = globalThis;
  const windowTarget = new EventTarget();
  // Lazily loaded parts of the prelude (automation.js, webapis.js). Each is
  // evaluated by native code on first use and hands its API back through
  // these internals, which are only reachable while it loads.
  const loaded = {};
  const internals = () => ({
    F,
    wrap,
    document,
    window,
    location,
    URL,
    Event,
    MouseEvent,
    PointerEvent,
    KeyboardEvent,
    InputEvent,
    UIEvent,
    Node,
    HTMLElement,
    Document,
    wrappers,
    detachedDocument,
    DocumentFragment,
    within,
    nodeList,
    EventTarget,
    reportError,
    stripHash,
    addTimer,
    setScroll: (x, y) => ([scrollX, scrollY] = [x, y]),
    chunk,
    latin1,
    activeElement: () => activeElement,
    setNav: (nav) => (pendingNav = nav),
    setDocHref: (href) => (docHref = href),
    automation: () => automation(),
    listens,
    now,
    clearTimer,
    realms,
    host: () => host,
    setHost: (page) => (host = page),
    // For inspector.js.
    timers,
    rejected,
    isFocusable,
    setNow: (ms) => (vnow = ms),
    setOnError: (fn) => (onError = fn),
    setView(width, height, words) {
      [viewWidth, viewHeight] = [width, height];
      Object.assign(MEDIA_WORDS, words);
    },
    pixelsOf: (source) => chunk("canvas").pixelsOf(source),
    needsElements: () => !!loaded.elements,
    provide: (name, api) => {
      loaded[name] = api;
      for (const [k, real] of Object.entries(api)) {
        const stub = lazyStubs[k];
        if (stub) {
          Object.setPrototypeOf(stub.prototype, real.prototype);
          Object.setPrototypeOf(stub, real);
        }
      }
    },
  });
  function chunk(name) {
    if (!(name in loaded)) {
      globalThis.__headless_chicken_withInternals = (fn) => fn(internals());
      try {
        F.load(name);
      } finally {
        delete globalThis.__headless_chicken_withInternals;
      }
    }
    return loaded[name];
  }
  const automation = () => chunk("automation");
  // Bytes as a string of characters below 256, the way they travel to Rust.
  function latin1(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; i += 8192) out += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192));
    return out;
  }
  let [viewWidth, viewHeight, pixelRatio, phone] = F.viewport();
  const MEDIA_WORDS = {
    all: true,
    screen: true,
    orientation: viewWidth > viewHeight ? "landscape" : "portrait",
    hover: phone ? "none" : "hover",
    "any-hover": phone ? "none" : "hover",
    pointer: phone ? "coarse" : "fine",
    "any-pointer": phone ? "coarse" : "fine",
    "prefers-color-scheme": "light",
    "prefers-reduced-motion": "no-preference",
  };
  // One condition of a media query, such as `(min-width: 40em)`,
  // `(400px <= width < 900px)` or `(hover)`.
  function mediaCondition(text) {
    const bare = text.replace(/^\(\s*|\s*\)$/g, "");
    const px = (v) => parseFloat(v) * (/r?em$/.test(v) ? 16 : 1);
    const size = (name) => (name === "width" ? viewWidth : viewHeight);
    const [name, value] = bare.split(/\s*:\s*/);
    if (value === undefined) {
      const range = /^(?:([\d.]+\w*)\s*(<=?|>=?)\s*)?(width|height)(?:\s*(<=?|>=?)\s*([\d.]+\w*))?$/.exec(bare);
      if (range) {
        const compare = (a, op, b) => (op === "<" ? a < b : op === "<=" ? a <= b : op === ">" ? a > b : a >= b);
        const [, low, op1, dim, op2, high] = range;
        return (!op1 || compare(px(low), op1, size(dim))) && (!op2 || compare(size(dim), op2, px(high)));
      }
      const word = MEDIA_WORDS[bare];
      return word === true || (word !== undefined && word !== "none");
    }
    const limit = /^(min-|max-)?(?:device-)?(width|height)$/.exec(name);
    if (!limit) return MEDIA_WORDS[name] === value;
    const [, bound, dim] = limit;
    return bound === "min-" ? size(dim) >= px(value) : bound === "max-" ? size(dim) <= px(value) : size(dim) === px(value);
  }
  const mediaMatches = (query) =>
    query.toLowerCase().split(",").some((part) => {
      const [, prefix, rest] = /^\s*(?:(not|only)\s+)?(.*?)\s*$/s.exec(part);
      return rest.split(/\s+and\s+/).every(mediaCondition) !== (prefix === "not");
    });

  // Stand-ins for the classes in webapis.js. Constructing one loads the
  // chunk; the stand-in's prototype then inherits the real one, so
  // `instanceof` and subclasses work.
  const lazyStubs = {};
  function lazyClass(name, statics = [], from = "webapis") {
    const stub = function (...args) {
      if (!new.target) throw new TypeError(`Failed to construct '${name}': use 'new'`);
      return Reflect.construct(chunk(from)[name], args, new.target);
    };
    for (const s of statics) stub[s] = (...args) => chunk(from)[name][s](...args);
    lazyStubs[name] = stub;
    return stub;
  }

  // Loaded on first use. Its `toLocale…` methods replace QuickJS's, which
  // ignore the locale and options.
  Object.defineProperty(globalThis, "Intl", {
    get: () => chunk("intl").Intl,
    set: (value) => Object.defineProperty(globalThis, "Intl", { value, writable: true, configurable: true }),
    configurable: true,
  });
  const localized = (C, name, format) =>
    Object.defineProperty(C.prototype, name, { value: format, writable: true, configurable: true, enumerable: false });
  localized(Date, "toLocaleString", function (l, o) { return chunk("intl").dateTime(this, l, o); });
  localized(Date, "toLocaleDateString", function (l, o) { return chunk("intl").date(this, l, o); });
  localized(Date, "toLocaleTimeString", function (l, o) { return chunk("intl").time(this, l, o); });
  localized(Number, "toLocaleString", function (l, o) { return chunk("intl").number(Number(this), l, o); });
  localized(BigInt, "toLocaleString", function (l, o) { return chunk("intl").number(BigInt(this), l, o); });
  localized(String, "localeCompare", function (that, l, o) { return chunk("intl").compare(this, that, l, o); });

  class Window {
    constructor() {
      throw new TypeError("Illegal constructor");
    }
    static [Symbol.hasInstance](value) {
      return value === window;
    }
  }
  class History {
    pushState(state, _t, url) {
      this.state = state;
      if (url) location.href = docHref = new URL(url, location.href).href;
    }
    replaceState(state, _t, url) {
      this.pushState(state, _t, url);
    }
    back() {}
    forward() {}
    go() {}
  }
  class DOMRect {
    constructor(x = 0, y = 0, width = 0, height = 0) {
      Object.assign(this, { x, y, width, height });
    }
    static fromRect({ x, y, width, height } = {}) {
      return new this(x, y, width, height);
    }
    get left() { return Math.min(this.x, this.x + this.width); }
    get right() { return Math.max(this.x, this.x + this.width); }
    get top() { return Math.min(this.y, this.y + this.height); }
    get bottom() { return Math.max(this.y, this.y + this.height); }
    toJSON() {
      const { x, y, width, height, top, right, bottom, left } = this;
      return { x, y, width, height, top, right, bottom, left };
    }
  }

  const globals = {
    Window,
    History,
    DOMRect,
    DOMRectReadOnly: DOMRect,
    AbortController: lazyClass("AbortController"),
    AbortSignal: lazyClass("AbortSignal", ["abort", "timeout", "any"]),
    DOMException: lazyClass("DOMException"),
    ReadableStream: lazyClass("ReadableStream", ["from"]),
    WritableStream: lazyClass("WritableStream"),
    TransformStream: lazyClass("TransformStream"),
    TextDecoderStream: lazyClass("TextDecoderStream"),
    TextEncoderStream: lazyClass("TextEncoderStream"),
    MessageChannel: lazyClass("MessageChannel"),
    MessagePort: lazyClass("MessagePort"),
    Blob: lazyClass("Blob"),
    File: lazyClass("File"),
    Animation: lazyClass("Animation"),
    Image: function (width, height) {
      const img = document.createElement("img");
      if (width !== undefined) img.setAttribute("width", width);
      if (height !== undefined) img.setAttribute("height", height);
      return img;
    },
    CSS: { escape: cssEscape, supports: (name, value) => F.supports(value === undefined ? String(name) : `(${name}: ${value})`) },
    reportError,
    FormData: lazyClass("FormData"),
    TextEncoder: lazyClass("TextEncoder"),
    TextDecoder: lazyClass("TextDecoder"),
    SVGElement,
    SVGSVGElement,
    MathMLElement,
    window,
    self: window,
    name: "",
    frameElement: null,
    opener: null,
    globalThis: window,
    top: window,
    parent: window,
    frames: window,
    document,
    location,
    navigator: {
      userAgent: F.userAgent(),
      language: "en-US",
      languages: ["en-US", "en"],
      platform: phone ? "Linux armv8l" : "Linux x86_64",
      vendor: "",
      onLine: true,
      cookieEnabled: true,
      webdriver: false,
      hardwareConcurrency: 4,
      maxTouchPoints: phone ? 5 : 0,
      sendBeacon: (url, body) => chunk("net").sendBeacon(url, body),
      clipboard: { writeText: () => Promise.resolve(), readText: () => Promise.resolve("") },
      // No `serviceWorker`: pages test for it with `in`.
      appCodeName: "Mozilla",
      appName: "Netscape",
      appVersion: F.userAgent().replace(/^Mozilla\//, ""),
      product: "Gecko",
      productSub: "20030107",
      doNotTrack: null,
      plugins: [],
      mimeTypes: [],
      pdfViewerEnabled: false,
      javaEnabled: () => false,
      permissions: { query: () => Promise.resolve({ state: "denied", onchange: null, ...noopListenerTarget }) },
    },
    history: Object.assign(Object.create(History.prototype), { length: 1, state: null }),
    screen: { width: viewWidth, height: viewHeight, availWidth: viewWidth, availHeight: viewHeight, colorDepth: 24, pixelDepth: 24 },
    innerWidth: viewWidth,
    innerHeight: viewHeight,
    outerWidth: viewWidth,
    outerHeight: viewHeight,
    devicePixelRatio: pixelRatio,
    ...(phone ? { ontouchstart: null, ontouchmove: null, ontouchend: null } : {}),
    isSecureContext: location.protocol === "https:",
    origin: location.origin,
    performance,
    localStorage: new Storage(),
    sessionStorage: new Storage(),
    console: makeConsole(),
    setTimeout: (fn, ms, ...args) => addTimer(fn, ms, args, false),
    setInterval: (fn, ms, ...args) => addTimer(fn, ms, args, true),
    clearTimeout: (id) => clearTimer(id),
    clearInterval: (id) => clearTimer(id),
    clearImmediate: (id) => clearTimer(id),
    setImmediate: (fn, ...args) => addTimer(fn, 0, args, false),
    requestAnimationFrame: (fn) => addTimer(() => runFrame(fn), nextFrame(), [], false),
    cancelAnimationFrame: (id) => clearTimer(id),
    requestIdleCallback: (fn) => addTimer(() => fn({ didTimeout: false, timeRemaining: () => 50 }), 1, [], false),
    cancelIdleCallback: (id) => clearTimer(id),
    queueMicrotask: (fn) => Promise.resolve().then(fn),
    structuredClone: (v, options) => (typeof v !== "symbol" && Object(v) !== v ? v : chunk("data").structuredClone(v, options)),
    fetch: (input, init) => chunk("net").fetch(input, init),
    URL,
    URLSearchParams,
    atob,
    btoa,
    getComputedStyle: (el, pseudo) => chunk("view").getComputedStyle(el, pseudo),
    matchMedia: (q) => ({ matches: mediaMatches(String(q)), media: String(q), onchange: null, ...noopListenerTarget }),
    getSelection: () => ({ rangeCount: 0, removeAllRanges() {}, addRange() {}, toString: () => "" }),
    scrollTo: (...args) => chunk("view").scrollPage(args, false),
    scroll: (...args) => chunk("view").scrollPage(args, false),
    scrollBy: (...args) => chunk("view").scrollPage(args, true),
    alert() {},
    confirm: () => false,
    prompt: () => null,
    open: () => null,
    close() {},
    focus() {},
    blur() {},
    postMessage: (...args) => chunk("data").postMessage(...args),
    print() {},
    addEventListener: (...a) => windowTarget.addEventListener(...a),
    removeEventListener: (...a) => windowTarget.removeEventListener(...a),
    dispatchEvent: (e) => {
      e.target = window;
      e._path = [window];
      invoke(window, e, true);
      if (!e._stop) invoke(window, e, false);
      return !e.defaultPrevented;
    },
    IntersectionObserver,
    customElements: {
      define: (name, C) => chunk("webapis").elements.define(name, C),
      get: (name) => chunk("webapis").elements.get(name),
      getName: (C) => chunk("webapis").elements.getName(C),
      whenDefined: (name) => chunk("webapis").elements.whenDefined(name),
      upgrade: (root) => chunk("webapis").elements.upgrade(root),
    },
    crypto: {
      getRandomValues: (array) => chunk("data").getRandomValues(array),
      randomUUID: () => chunk("data").randomUUID(),
      get subtle() {
        return chunk("data").subtle;
      },
    },
    EventTarget,
    Event,
    CustomEvent,
    UIEvent,
    MouseEvent,
    PointerEvent,
    KeyboardEvent,
    FocusEvent,
    InputEvent,
    Node,
    CharacterData,
    Text,
    Comment,
    Element,
    HTMLElement,
    HTMLAnchorElement,
    HTMLScriptElement,
    HTMLImageElement,
    HTMLLinkElement,
    HTMLMetaElement,
    HTMLInputElement,
    HTMLTextAreaElement,
    HTMLSelectElement,
    HTMLOptionElement,
    HTMLButtonElement,
    HTMLFormElement,
    HTMLTemplateElement,
    HTMLIFrameElement,
    HTMLDialogElement,
    HTMLDetailsElement,
    HTMLSlotElement,
    HTMLStyleElement,
    HTMLCanvasElement,
    HTMLMediaElement,
    HTMLVideoElement: HTMLMediaElement,
    HTMLAudioElement: HTMLMediaElement,
    HTMLTrackElement,
    HTMLDivElement: HTMLElement,
    HTMLSpanElement: HTMLElement,
    HTMLBodyElement: HTMLElement,
    HTMLHeadElement: HTMLElement,
    HTMLHtmlElement: HTMLElement,
    Document,
    HTMLDocument: Document,
    DocumentFragment,
    Storage,
  };
  for (const [k, v] of Object.entries(globals)) {
    Object.defineProperty(globalThis, k, { value: v, writable: true, configurable: true, enumerable: false });
  }
  let [scrollX, scrollY] = [0, 0];
  for (const [name, get] of Object.entries({ scrollX: () => scrollX, scrollY: () => scrollY, pageXOffset: () => scrollX, pageYOffset: () => scrollY })) {
    Object.defineProperty(globalThis, name, { get, set: (value) => Object.defineProperty(globalThis, name, { value, writable: true, configurable: true }), configurable: true });
  }
  // Classes many pages never use. Reading one loads its chunk.
  const lazyNames = (from, names) => {
    for (const name of names.split(" ")) {
      Object.defineProperty(globalThis, name, {
        get: () => chunk(from)[name],
        set: (value) => Object.defineProperty(globalThis, name, { value, writable: true, configurable: true }),
        configurable: true,
        enumerable: false,
      });
    }
  };
  lazyNames("canvas", "CanvasRenderingContext2D OffscreenCanvasRenderingContext2D CanvasGradient CanvasPattern Path2D TextMetrics ImageData ImageBitmap OffscreenCanvas DOMMatrix DOMMatrixReadOnly DOMPoint DOMPointReadOnly createImageBitmap");
  lazyNames(
    "webgl",
    "WebGLRenderingContext WebGL2RenderingContext WebGLProgram WebGLShader WebGLBuffer WebGLTexture WebGLFramebuffer WebGLRenderbuffer WebGLVertexArrayObject WebGLQuery WebGLSampler WebGLSync WebGLTransformFeedback WebGLUniformLocation WebGLActiveInfo WebGLShaderPrecisionFormat WebGLContextEvent",
  );
  lazyNames("view", "MutationObserver ResizeObserver");
  lazyNames("elements", "ShadowRoot");
  lazyNames("realm", "Worker SharedWorker");
  lazyNames("wasm", "WebAssembly");
  lazyNames("data", "FileReader CryptoKey SubtleCrypto PerformanceEntry PerformanceMark PerformanceMeasure PerformanceObserver BroadcastChannel");
  lazyNames("database", "indexedDB IDBFactory IDBDatabase IDBObjectStore IDBIndex IDBKeyRange IDBTransaction IDBRequest IDBOpenDBRequest IDBCursor IDBCursorWithValue IDBVersionChangeEvent");
  lazyNames("net", "Headers Request Response XMLHttpRequest XMLHttpRequestEventTarget XMLHttpRequestUpload WebSocket EventSource");
  lazyNames(
    "webapis",
      "ErrorEvent PromiseRejectionEvent MessageEvent ProgressEvent PopStateEvent HashChangeEvent PageTransitionEvent StorageEvent TransitionEvent AnimationEvent SubmitEvent WheelEvent DragEvent ClipboardEvent CloseEvent CompositionEvent " +
      "NodeList HTMLCollection NamedNodeMap DOMTokenList DOMStringMap Attr DocumentType Range Selection NodeFilter TreeWalker NodeIterator DOMParser XMLSerializer " +
      "CSSStyleDeclaration StyleSheet CSSStyleSheet StyleSheetList CSSRule SVGAElement SVGGraphicsElement SVGAnimatedString HTMLUnknownElement IntersectionObserverEntry Navigator Location Screen Performance " +
      // Elements without a class of their own.
      "HTMLAreaElement HTMLBRElement HTMLEmbedElement HTMLFieldSetElement HTMLHeadingElement HTMLHRElement HTMLLabelElement HTMLLIElement HTMLObjectElement HTMLOListElement HTMLOptGroupElement HTMLParagraphElement HTMLPictureElement HTMLPreElement HTMLProgressElement HTMLQuoteElement HTMLSourceElement HTMLTableElement HTMLTableCellElement HTMLTableRowElement HTMLTableSectionElement HTMLTitleElement HTMLUListElement",
  );
  Object.defineProperty(document, "adoptedStyleSheets", {
    get: () => {
      const { adopt, adopted } = chunk("elements");
      return adopted(document) ?? (adopt(document, []), adopted(document));
    },
    set: (sheets) => {
      // Most pages that set it set it to nothing.
      if (loaded.elements || sheets.length) chunk("elements").adopt(document, sheets);
    },
    configurable: true,
  });
  globalThis.onerror = null;
  globalThis.onload = null;

  // Starts an action and returns a function that runs it to its next pause:
  // 1 where a browser runs promise jobs, 2 where the user's next key or
  // button press lets short timers run too, 0 when it is done.
  globalThis.__headless_chicken_act = (kind, h, arg) => {
    const steps = automation().act(kind, h, arg);
    return () => {
      const { done, value } = steps.next();
      return done ? 0 : (value ?? 1);
    };
  };
  // Returns [url, method, body, target] for a navigation the page asked for.
  globalThis.__headless_chicken_takeNavigation = () => {
    let nav = pendingNav;
    pendingNav = null;
    if (!nav && stripHash(location.href) !== stripHash(docHref)) nav = { url: location.href, body: null };
    docHref = location.href;
    return nav ? [nav.url, nav.body === null ? "GET" : "POST", nav.body ?? "", nav.target ?? ""] : null;
  };
  globalThis.__headless_chicken_vnow = () => vnow;
  globalThis.__headless_chicken_inspect = (setup) => chunk("inspector").start(setup);
  // Elements are global variables under their ids.
  globalThis.__headless_chicken_names = (names) => {
    for (const name of names) {
      if (name in globalThis) continue;
      Object.defineProperty(globalThis, name, {
        get: () => document.getElementById(name) ?? undefined,
        set: (value) => Object.defineProperty(globalThis, name, { value, writable: true, configurable: true, enumerable: true }),
        configurable: true,
      });
    }
  };
  globalThis.__headless_chicken_arrived = (id, worked) => chunk("elements").arrived(id, worked);
  globalThis.__headless_chicken_pictured = (id, made) => chunk("canvas").pictured(id, made);
  // Bytes for a worker have to be of its own kind.
  const ownBytes = (v) => (host && typeof v === "object" && v ? new Uint8Array(v) : v);
  globalThis.__headless_chicken_fetched = (id, status, body, ...rest) => {
    for (const realm of realms) realm.__headless_chicken_fetched(id, status, body, ...rest);
    loaded.net?.fetched(id, status, ownBytes(body), ...rest);
  };
  globalThis.__headless_chicken_heard = (id, kind, data, code) => {
    for (const realm of realms) realm.__headless_chicken_heard(id, kind, data, code);
    loaded.net?.heard(id, kind, ownBytes(data), code);
  };
  globalThis.__headless_chicken_realm = (realm) => chunk("realm").arrived(realm);
  globalThis.__headless_chicken_enter = (page) => chunk("realm").enter(page);
  globalThis.__headless_chicken_rejection = (promise, reason, handled) => {
    if (handled) rejected.delete(promise);
    else rejected.set(promise, reason);
  };
  globalThis.__headless_chicken_flushRejections = () => {
    for (const realm of realms) realm.__headless_chicken_flushRejections();
    for (const [promise, reason] of [...rejected]) {
      rejected.delete(promise);
      const event = new Event("unhandledrejection", { cancelable: true });
      event.promise = promise;
      event.reason = reason;
      if (window.dispatchEvent(event)) {
        F.error(`Unhandled rejection: ${reason instanceof Error ? `${reason.name}: ${reason.message}\n${reason.stack ?? ""}` : fmt([reason])}`);
      }
    }
  };
  // Screenshots, snapshots and extracts read the DOM, where a form control
  // shows its attribute, not the value a script or the user set. Called by
  // Rust after the page loads and after every action.
  globalThis.__headless_chicken_syncForms = () => {
    loaded.canvas?.show();
    if (!dirtyControls) return;
    for (const el of dirtyControls) {
      if (el.localName === "textarea") {
        if (el.textContent !== el.value) el.textContent = el.value;
      } else if (isTick(el)) showTick(el);
      else if (el.value === "") el.removeAttribute("value"); // shows the placeholder
      else if (el.getAttribute("value") !== el.value) el.setAttribute("value", el.value);
    }
    dirtyControls = null;
  };

  // Hooks called from Rust.
  globalThis.__headless_chicken_currentScript = (h) => {
    currentScript = h ? wrap(h) : null;
  };
  globalThis.__headless_chicken_lifecycle = () => {
    for (const h of F.query(document.__h, "img[onload]", false)) heeded(wrap(h));
    for (const h of F.query(document.__h, "link[onload]", false)) awaited(wrap(h));
    readyState = "interactive";
    document.dispatchEvent(new Event("readystatechange"));
    document.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true }));
    readyState = "complete";
    document.dispatchEvent(new Event("readystatechange"));
    window.dispatchEvent(new Event("load"));
    window.dispatchEvent(new Event("pageshow"));
  };
})();
