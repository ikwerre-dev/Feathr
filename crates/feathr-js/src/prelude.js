// Feathr DOM prelude. Runs once per page before any page script.
// Builds browser globals on top of the native `__feathr` bindings.
(() => {
  "use strict";
  const F = globalThis.__feathr;
  delete globalThis.__feathr;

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
  class UIEvent extends Event {}
  class MouseEvent extends UIEvent {}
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
      for (const k of ["altKey", "ctrlKey", "metaKey", "shiftKey", "repeat"]) this[k] = !!init[k];
    }
  }
  class FocusEvent extends UIEvent {}
  class InputEvent extends UIEvent {
    constructor(type, init = {}) {
      super(type, init);
      this.data = init.data ?? null;
      this.inputType = init.inputType ?? "";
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

  function invoke(target, event) {
    event.currentTarget = target;
    const handler = target["on" + event.type] ?? inlineHandler(target, event.type);
    if (typeof handler === "function") {
      try {
        if (handler.call(target, event) === false) event.preventDefault();
      } catch (e) {
        reportError(e);
      }
    }
    const list = listenersOf(target).get(event.type);
    if (!list) return;
    for (const entry of [...list]) {
      if (event._stopNow) break;
      if (entry.once) list.splice(list.indexOf(entry), 1);
      try {
        if (typeof entry.fn === "function") entry.fn.call(target, event);
        else entry.fn.handleEvent(event);
      } catch (e) {
        reportError(e);
      }
    }
  }

  class EventTarget {
    addEventListener(type, fn, opts) {
      if (!fn) return;
      const once = typeof opts === "object" && !!opts?.once;
      const m = listenersOf(this);
      if (!m.has(type)) m.set(type, []);
      const list = m.get(type);
      if (!list.some((e) => e.fn === fn)) list.push({ fn, once });
    }
    removeEventListener(type, fn) {
      const list = listenersOf(this).get(type);
      if (list) {
        const i = list.findIndex((e) => e.fn === fn);
        if (i >= 0) list.splice(i, 1);
      }
    }
    dispatchEvent(event) {
      event.target = this;
      const path = [this];
      if (this instanceof Node) {
        let p = this.parentNode;
        while (p) {
          path.push(p);
          p = p.parentNode;
        }
        if (path[path.length - 1] instanceof Document && event.type !== "load") path.push(window);
      }
      event._path = path;
      event.eventPhase = 2;
      invoke(this, event);
      if (event.bubbles) {
        event.eventPhase = 3;
        for (let i = 1; i < path.length && !event._stop; i++) invoke(path[i], event);
      }
      event.eventPhase = 0;
      event.currentTarget = null;
      return !event.defaultPrevented;
    }
  }

  function reportError(e) {
    F.console("error", e && e.stack ? `${e}\n${e.stack}` : String(e));
  }

  // ---------------------------------------------------------------- nodes
  const wrappers = new Map();
  const FRAGMENT_TAG = "feathr-fragment";

  function wrap(h) {
    if (!h) return null;
    let n = wrappers.get(h);
    if (n) return n;
    const kind = F.kind(h);
    let C = Node;
    if (kind === 1) {
      const tag = F.tag(h);
      C = tag === FRAGMENT_TAG ? DocumentFragment : (ELEMENT_CLASSES[tag] ?? HTMLElement);
    } else if (kind === 3) C = Text;
    else if (kind === 8) C = Comment;
    else if (kind === 9) C = Document;
    n = Object.create(C.prototype);
    Object.defineProperty(n, "__h", { value: h });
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
      return F.children(this.__h).map(wrap);
    }
    get firstChild() {
      return this.childNodes[0] ?? null;
    }
    get lastChild() {
      const c = this.childNodes;
      return c[c.length - 1] ?? null;
    }
    get nextSibling() {
      const p = this.parentNode;
      if (!p) return null;
      const c = p.childNodes;
      return c[c.indexOf(this) + 1] ?? null;
    }
    get previousSibling() {
      const p = this.parentNode;
      if (!p) return null;
      const c = p.childNodes;
      const i = c.indexOf(this);
      return i > 0 ? c[i - 1] : null;
    }
    get isConnected() {
      let n = this;
      while (n.parentNode) n = n.parentNode;
      return n instanceof Document;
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
        for (const c of child.childNodes) this.insertBefore(c, ref);
        return child;
      }
      if (!F.insert(this.__h, handle(child), ref ? handle(ref) : 0)) {
        throw new Error("HierarchyRequestError: the node cannot be inserted here");
      }
      return child;
    }
    removeChild(child) {
      if (child.parentNode !== this) throw new Error("NotFoundError: not a child of this node");
      F.detach(child.__h);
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
    isSameNode(other) {
      return this === other;
    }
    getRootNode() {
      let n = this;
      while (n.parentNode) n = n.parentNode;
      return n;
    }
    normalize() {}
  }
  for (const [k, v] of Object.entries({ ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 })) {
    Node[k] = v;
    Node.prototype[k] = v;
  }

  // Shared by elements, documents and fragments.
  const ParentNodeMixin = {
    get children() {
      return this.childNodes.filter((n) => n instanceof Element);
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
      return wrap(F.query(this.__h, String(sel), true)[0] ?? 0);
    },
    querySelectorAll(sel) {
      return nodeList(F.query(this.__h, String(sel), false).map(wrap));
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
  const mixin = (C, m) => Object.defineProperties(C.prototype, Object.getOwnPropertyDescriptors(m));

  function nodeList(arr) {
    arr.item = (i) => arr[i] ?? null;
    return arr;
  }
  function cssEscape(s) {
    return String(s).replace(/([^a-zA-Z0-9_ -￿-])/g, "\\$1");
  }

  class CharacterData extends Node {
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
      F.detach(this.__h);
    }
  }
  class Text extends CharacterData {
    get nodeName() {
      return "#text";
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

  function classList(el) {
    const read = () => (el.getAttribute("class") ?? "").split(/\s+/).filter(Boolean);
    const write = (list) => el.setAttribute("class", list.join(" "));
    return {
      get length() {
        return read().length;
      },
      get value() {
        return el.getAttribute("class") ?? "";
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
      forEach: (fn) => read().forEach(fn),
      [Symbol.iterator]: () => read()[Symbol.iterator](),
      toString: () => el.getAttribute("class") ?? "",
    };
  }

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
  function cached(el, key, make) {
    let c = attrCache.get(el);
    if (!c) attrCache.set(el, (c = {}));
    return c[key] ?? (c[key] = make(el));
  }

  class Element extends Node {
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
      return "http://www.w3.org/1999/xhtml";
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
      return cached(this, "classList", classList);
    }
    get style() {
      return cached(this, "style", styleObject);
    }
    get dataset() {
      return cached(this, "dataset", dataset);
    }
    get attributes() {
      return this.getAttributeNames().map((name) => ({ name, value: this.getAttribute(name), nodeName: name, nodeValue: this.getAttribute(name) }));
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
      return this.textContent;
    }
    set innerText(v) {
      this.textContent = v;
    }
    get outerText() {
      return this.textContent;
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
      return F.matches(this.__h, String(sel));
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
    before(...nodes) {
      const p = this.parentNode;
      if (p) for (const n of nodes) p.insertBefore(toNode(n), this);
    }
    after(...nodes) {
      const p = this.parentNode;
      if (!p) return;
      const next = this.nextSibling;
      for (const n of nodes) p.insertBefore(toNode(n), next);
    }
    replaceWith(...nodes) {
      this.before(...nodes);
      this.remove();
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
    getBoundingClientRect() {
      return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0, toJSON() { return this; } };
    }
    getClientRects() {
      return [];
    }
    get offsetWidth() { return 0; }
    get offsetHeight() { return 0; }
    get clientWidth() { return 0; }
    get clientHeight() { return 0; }
    get scrollWidth() { return 0; }
    get scrollHeight() { return 0; }
    scrollIntoView() {}
    scrollTo() {}
    focus() {
      activeElement = this;
      this.dispatchEvent(new FocusEvent("focus"));
    }
    blur() {
      if (activeElement === this) activeElement = null;
      this.dispatchEvent(new FocusEvent("blur"));
    }
    click() {
      automation().activate(this);
    }
    attachShadow() {
      const root = document.createElement("div");
      return root;
    }
    animate() {
      return { finished: Promise.resolve(), cancel() {}, play() {}, pause() {} };
    }
  }
  mixin(Element, ParentNodeMixin);

  class HTMLElement extends Element {
    get hidden() {
      return this.hasAttribute("hidden");
    }
    set hidden(v) {
      this.toggleAttribute("hidden", !!v);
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
  reflect(HTMLAnchorElement, ["target", "rel", "download"]);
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
      return true;
    }
    get naturalWidth() {
      return Number(this.getAttribute("width") ?? 0);
    }
    get naturalHeight() {
      return Number(this.getAttribute("height") ?? 0);
    }
  }
  reflectUrl(HTMLImageElement, ["src"]);
  reflect(HTMLImageElement, ["alt", "srcset", "sizes", "loading", "width", "height"]);
  class HTMLLinkElement extends HTMLElement {}
  reflectUrl(HTMLLinkElement, ["href"]);
  reflect(HTMLLinkElement, ["rel", "type", "as", "media"]);
  class HTMLMetaElement extends HTMLElement {}
  reflect(HTMLMetaElement, ["name", "content", "charset"]);

  // Form controls keep their current value as a property, like browsers;
  // the attribute is only the default.
  const values = new WeakMap();
  // Controls whose value or checked state changed since the DOM last
  // showed it; `__feathr_syncForms` copies them into attributes.
  let dirtyControls = null;
  const touch = (el) => (dirtyControls ??= new Set()).add(el);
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
  reflect(HTMLInputElement, ["type", "name", "placeholder", "autocomplete", "min", "max", "step", "pattern"]);
  reflectBool(HTMLInputElement, ["disabled", "required", "readOnly", "multiple"]);
  class HTMLTextAreaElement extends HTMLElement {
    get value() {
      return values.has(this) ? values.get(this) : this.textContent;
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
  reflectBool(HTMLSelectElement, ["disabled", "required", "multiple"]);
  class HTMLButtonElement extends HTMLElement {
    get form() {
      return this.closest("form");
    }
  }
  reflect(HTMLButtonElement, ["type", "name", "value"]);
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
      const frag = document.createDocumentFragment();
      for (const c of this.childNodes) frag.appendChild(c.cloneNode(true));
      return frag;
    }
  }
  class HTMLIFrameElement extends HTMLElement {
    get contentWindow() {
      return null;
    }
    get contentDocument() {
      return null;
    }
  }
  reflectUrl(HTMLIFrameElement, ["src"]);
  class HTMLCanvasElement extends HTMLElement {
    getContext() {
      return null;
    }
    toDataURL() {
      return "data:,";
    }
  }
  class HTMLMediaElement extends HTMLElement {
    play() {
      return Promise.resolve();
    }
    pause() {}
    load() {}
  }

  class SVGElement extends Element {}
  class SVGSVGElement extends SVGElement {}
  class MathMLElement extends Element {}

  // Only the root: SVG children wrap as HTMLElement. A table entry per
  // SVG tag, or a regex test per element, costs every page time.
  const ELEMENT_CLASSES = {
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
    canvas: HTMLCanvasElement,
    video: HTMLMediaElement,
    audio: HTMLMediaElement,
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
  let readyState = "loading";
  let currentScript = null;
  let cookieJar = new Map();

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
    get activeElement() {
      return activeElement ?? this.body;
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
      return [...cookieJar].map(([k, v]) => `${k}=${v}`).join("; ");
    }
    set cookie(v) {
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
      return wrap(F.create(String(tag)));
    }
    createElementNS(_, tag) {
      return this.createElement(tag);
    }
    createTextNode(text) {
      return wrap(F.createText(String(text)));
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
      return e;
    }
    createRange() {
      return { selectNodeContents() {}, createContextualFragment: (html) => { const d = this.createElement("div"); d.innerHTML = html; const f = this.createDocumentFragment(); for (const c of d.childNodes) f.appendChild(c); return f; } };
    }
    createTreeWalker(root) {
      const all = [root, ...root.querySelectorAll("*")];
      let i = 0;
      return { currentNode: root, nextNode() { i++; return (this.currentNode = all[i] ?? null); } };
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
    get implementation() {
      return { hasFeature: () => true, createHTMLDocument: () => document };
    }
  }
  mixin(Document, ParentNodeMixin);

  const document = wrap(F.document());

  // ----------------------------------------------------------- URL & co.
  class URLSearchParams {
    constructor(init = "") {
      this._p = [];
      if (typeof init === "string") {
        for (const part of init.replace(/^\?/, "").split("&")) {
          if (!part) continue;
          const i = part.indexOf("=");
          const dec = (s) => decodeURIComponent(s.replace(/\+/g, " "));
          this._p.push(i < 0 ? [dec(part), ""] : [dec(part.slice(0, i)), dec(part.slice(i + 1))]);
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
    has(k) {
      return this._p.some(([n]) => n === k);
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
      return this._p.map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`).join("&");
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
  function addTimer(fn, delay, args, repeat) {
    if (typeof fn !== "function") {
      const code = String(fn);
      fn = () => (0, eval)(code);
    }
    const ms = Math.max(0, Number(delay) || 0);
    const id = ++timerSeq;
    timers.set(id, { due: vnow + ms, fn, args, every: repeat ? Math.max(1, ms) : 0, seq: id });
    return id;
  }
  globalThis.__feathr_runNextTimer = (horizon) => {
    let bestId = 0;
    let best = null;
    for (const [id, t] of timers) {
      if (!best || t.due < best.due || (t.due === best.due && t.seq < best.seq)) {
        best = t;
        bestId = id;
      }
    }
    if (!best) return 0;
    if (best.due > horizon) return 2;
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
    now: () => vnow + realNow(),
    mark() {},
    measure() {},
    getEntriesByType: () => [],
    getEntriesByName: () => [],
    clearMarks() {},
    clearMeasures() {},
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

  // ------------------------------------------------------------- network
  class Headers {
    constructor(init) {
      this._h = new Map();
      if (init) for (const [k, v] of init instanceof Headers ? init._h : Object.entries(init)) this._h.set(k.toLowerCase(), String(v));
    }
    get(k) {
      return this._h.get(String(k).toLowerCase()) ?? null;
    }
    set(k, v) {
      this._h.set(String(k).toLowerCase(), String(v));
    }
    has(k) {
      return this._h.has(String(k).toLowerCase());
    }
    append(k, v) {
      this.set(k, v);
    }
    delete(k) {
      this._h.delete(String(k).toLowerCase());
    }
    forEach(fn) {
      this._h.forEach((v, k) => fn(v, k, this));
    }
    entries() {
      return this._h.entries();
    }
    [Symbol.iterator]() {
      return this._h.entries();
    }
  }
  class Response {
    constructor(body = "", init = {}) {
      this._body = String(body ?? "");
      this.status = init.status ?? 200;
      this.statusText = init.statusText ?? "";
      this.ok = this.status >= 200 && this.status < 300;
      this.headers = new Headers(init.headers);
      this.url = init.url ?? "";
      this.redirected = false;
      this.type = "basic";
      this.bodyUsed = false;
    }
    text() {
      this.bodyUsed = true;
      return Promise.resolve(this._body);
    }
    json() {
      this.bodyUsed = true;
      return new Promise((res) => res(JSON.parse(this._body)));
    }
    arrayBuffer() {
      return Promise.reject(new TypeError("arrayBuffer() is not supported"));
    }
    blob() {
      return Promise.reject(new TypeError("blob() is not supported"));
    }
    clone() {
      return new Response(this._body, this);
    }
  }
  class Request {
    constructor(input, init = {}) {
      this.url = typeof input === "string" ? input : (input?.url ?? String(input));
      this.method = (init.method ?? "GET").toUpperCase();
      this.headers = new Headers(init.headers);
    }
  }
  function fetch(input, init = {}) {
    const url = typeof input === "string" ? input : (input?.url ?? String(input));
    const method = (init.method ?? input?.method ?? "GET").toUpperCase();
    return new Promise((resolve, reject) => {
      if (method !== "GET") {
        reject(new TypeError(`fetch: ${method} is not supported yet`));
        return;
      }
      const result = F.fetch(url);
      if (!result) reject(new TypeError("Failed to fetch"));
      else resolve(new Response(result[1], { status: Number(result[0]), url: F.resolve(url, null) ?? url }));
    });
  }
  class XMLHttpRequest extends EventTarget {
    constructor() {
      super();
      this.readyState = 0;
      this.status = 0;
      this.statusText = "";
      this.responseText = "";
      this.response = "";
      this.responseType = "";
      this.timeout = 0;
      this.withCredentials = false;
    }
    open(method, url) {
      this._method = String(method).toUpperCase();
      this._url = String(url);
      this.readyState = 1;
    }
    setRequestHeader() {}
    getResponseHeader() {
      return null;
    }
    getAllResponseHeaders() {
      return "";
    }
    abort() {}
    send() {
      setTimeout(() => {
        const result = this._method === "GET" ? F.fetch(this._url) : null;
        this.readyState = 4;
        if (result) {
          this.status = Number(result[0]);
          this.responseText = result[1];
          this.response = this.responseType === "json" ? JSON.parse(result[1]) : result[1];
        }
        const fire = (type) => {
          const e = new Event(type);
          this.dispatchEvent(e);
        };
        fire("readystatechange");
        fire(result ? "load" : "error");
        fire("loadend");
      }, 0);
    }
  }
  for (const [k, v] of Object.entries({ UNSENT: 0, OPENED: 1, HEADERS_RECEIVED: 2, LOADING: 3, DONE: 4 })) XMLHttpRequest[k] = v;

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
  const noopListenerTarget = { addListener() {}, removeListener() {}, addEventListener() {}, removeEventListener() {} };

  const window = globalThis;
  const windowTarget = new EventTarget();
  // Lazily loaded parts of the prelude (automation.js, webapis.js). Each is
  // evaluated by native code on first use and hands its API back through
  // these internals, which are only reachable while it loads.
  const loaded = {};
  const internals = () => ({
    wrap,
    document,
    window,
    location,
    URL,
    Event,
    MouseEvent,
    KeyboardEvent,
    InputEvent,
    EventTarget,
    reportError,
    stripHash,
    activeElement: () => activeElement,
    setNav: (nav) => (pendingNav = nav),
    setDocHref: (href) => (docHref = href),
    automation: () => automation(),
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
      globalThis.__feathr_withInternals = (fn) => fn(internals());
      try {
        F.load(name);
      } finally {
        delete globalThis.__feathr_withInternals;
      }
    }
    return loaded[name];
  }
  const automation = () => chunk("automation");
  // Stand-ins for the classes in webapis.js. Constructing one loads the
  // chunk; the stand-in's prototype then inherits the real one, so
  // `instanceof` and subclasses work.
  const lazyStubs = {};
  function lazyClass(name) {
    const stub = function (...args) {
      if (!new.target) throw new TypeError(`Failed to construct '${name}': use 'new'`);
      return Reflect.construct(chunk("webapis")[name], args, new.target);
    };
    lazyStubs[name] = stub;
    return stub;
  }

  const globals = {
    AbortController: lazyClass("AbortController"),
    AbortSignal: lazyClass("AbortSignal"),
    FormData: lazyClass("FormData"),
    TextEncoder: lazyClass("TextEncoder"),
    TextDecoder: lazyClass("TextDecoder"),
    SVGElement,
    SVGSVGElement,
    MathMLElement,
    window,
    self: window,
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
      platform: "Linux x86_64",
      vendor: "",
      onLine: true,
      cookieEnabled: true,
      webdriver: false,
      hardwareConcurrency: 4,
      maxTouchPoints: 0,
      sendBeacon: () => true,
      clipboard: { writeText: () => Promise.resolve(), readText: () => Promise.resolve("") },
      serviceWorker: undefined,
    },
    history: {
      length: 1,
      state: null,
      pushState(state, _t, url) {
        this.state = state;
        if (url) location.href = docHref = new URL(url, location.href).href;
      },
      replaceState(state, _t, url) {
        this.pushState(state, _t, url);
      },
      back() {},
      forward() {},
      go() {},
    },
    screen: { width: 1280, height: 800, availWidth: 1280, availHeight: 800, colorDepth: 24, pixelDepth: 24 },
    innerWidth: 1280,
    innerHeight: 800,
    outerWidth: 1280,
    outerHeight: 800,
    devicePixelRatio: 1,
    scrollX: 0,
    scrollY: 0,
    pageXOffset: 0,
    pageYOffset: 0,
    isSecureContext: location.protocol === "https:",
    origin: location.origin,
    performance,
    localStorage: new Storage(),
    sessionStorage: new Storage(),
    console: Object.fromEntries(
      ["log", "info", "warn", "error", "debug", "trace", "dir", "table"].map((level) => [
        level,
        (...args) => F.console(["trace", "dir", "table"].includes(level) ? "log" : level, fmt(args)),
      ]),
    ),
    setTimeout: (fn, ms, ...args) => addTimer(fn, ms, args, false),
    setInterval: (fn, ms, ...args) => addTimer(fn, ms, args, true),
    clearTimeout: (id) => timers.delete(id),
    clearInterval: (id) => timers.delete(id),
    setImmediate: (fn, ...args) => addTimer(fn, 0, args, false),
    requestAnimationFrame: (fn) => addTimer(() => fn(performance.now()), 16, [], false),
    cancelAnimationFrame: (id) => timers.delete(id),
    requestIdleCallback: (fn) => addTimer(() => fn({ didTimeout: false, timeRemaining: () => 50 }), 1, [], false),
    cancelIdleCallback: (id) => timers.delete(id),
    queueMicrotask: (fn) => Promise.resolve().then(fn),
    structuredClone: (v) => (v === undefined ? undefined : JSON.parse(JSON.stringify(v))),
    fetch,
    Headers,
    Request,
    Response,
    XMLHttpRequest,
    URL,
    URLSearchParams,
    atob,
    btoa,
    getComputedStyle: (el) => el.style,
    matchMedia: (q) => ({ matches: false, media: String(q), onchange: null, ...noopListenerTarget }),
    getSelection: () => ({ rangeCount: 0, removeAllRanges() {}, addRange() {}, toString: () => "" }),
    scrollTo() {},
    scrollBy() {},
    scroll() {},
    alert() {},
    confirm: () => false,
    prompt: () => null,
    open: () => null,
    close() {},
    focus() {},
    blur() {},
    postMessage() {},
    print() {},
    addEventListener: (...a) => windowTarget.addEventListener(...a),
    removeEventListener: (...a) => windowTarget.removeEventListener(...a),
    dispatchEvent: (e) => {
      e.target = window;
      invoke(windowTarget, e);
      if (typeof window["on" + e.type] === "function") {
        try {
          window["on" + e.type](e);
        } catch (err) {
          reportError(err);
        }
      }
      return !e.defaultPrevented;
    },
    MutationObserver: Observer,
    IntersectionObserver: Observer,
    ResizeObserver: Observer,
    PerformanceObserver: Observer,
    customElements: { define() {}, get() {}, whenDefined: () => Promise.resolve(), upgrade() {} },
    crypto: {
      getRandomValues(arr) {
        for (let i = 0; i < arr.length; i++) arr[i] = Math.floor(Math.random() * 256);
        return arr;
      },
      randomUUID() {
        const h = [...Array(32)].map(() => Math.floor(Math.random() * 16).toString(16));
        h[12] = "4";
        return `${h.slice(0, 8).join("")}-${h.slice(8, 12).join("")}-${h.slice(12, 16).join("")}-${h.slice(16, 20).join("")}-${h.slice(20).join("")}`;
      },
    },
    EventTarget,
    Event,
    CustomEvent,
    UIEvent,
    MouseEvent,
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
    HTMLCanvasElement,
    HTMLMediaElement,
    HTMLVideoElement: HTMLMediaElement,
    HTMLAudioElement: HTMLMediaElement,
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
  globalThis.onerror = null;
  globalThis.onload = null;

  globalThis.__feathr_act = (kind, h, arg) => automation().act(kind, h, arg);
  // Returns [url, method, body] for a navigation the page asked for.
  globalThis.__feathr_takeNavigation = () => {
    let nav = pendingNav;
    pendingNav = null;
    if (!nav && stripHash(location.href) !== stripHash(docHref)) nav = { url: location.href, body: null };
    docHref = location.href;
    return nav ? [nav.url, nav.body === null ? "GET" : "POST", nav.body ?? ""] : null;
  };
  globalThis.__feathr_vnow = () => vnow;
  // Screenshots, snapshots and extracts read the DOM, where a form control
  // shows its attribute, not the value a script or the user set. Called by
  // Rust after the page loads and after every action.
  globalThis.__feathr_syncForms = () => {
    if (!dirtyControls) return;
    for (const el of dirtyControls) {
      if (el.localName === "textarea") {
        if (el.textContent !== el.value) el.textContent = el.value;
      } else if (/^(checkbox|radio)$/i.test(el.getAttribute("type") ?? "")) {
        if (el.hasAttribute("checked") !== el.checked) el.toggleAttribute("checked", el.checked);
      } else if (el.value === "") el.removeAttribute("value"); // shows the placeholder
      else if (el.getAttribute("value") !== el.value) el.setAttribute("value", el.value);
    }
    dirtyControls = null;
  };

  // Hooks called from Rust.
  globalThis.__feathr_currentScript = (h) => {
    currentScript = h ? wrap(h) : null;
  };
  globalThis.__feathr_lifecycle = () => {
    readyState = "interactive";
    document.dispatchEvent(new Event("readystatechange"));
    document.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true }));
    readyState = "complete";
    document.dispatchEvent(new Event("readystatechange"));
    window.dispatchEvent(new Event("load"));
    window.dispatchEvent(new Event("pageshow"));
  };
})();
