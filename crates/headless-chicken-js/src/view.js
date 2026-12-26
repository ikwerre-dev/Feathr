// What a page sees of itself: positions, computed styles, scrolling, and
// observers of changes. Loaded the first time a page uses one.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, document, window, Event, wrap, nodeList, addTimer, HTMLElement } = I;
  const kebab = (s) => s.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());

  // ------------------------------------------------------ computed styles
  const LISTED =
    "align-content align-items align-self animation-delay animation-duration animation-name aspect-ratio background-attachment background-clip background-color background-image background-origin background-position-x background-position-y background-repeat background-size border-bottom-color border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width border-collapse border-left-color border-left-style border-left-width border-right-color border-right-style border-right-width border-spacing border-top-color border-top-left-radius border-top-right-radius border-top-style border-top-width bottom box-shadow box-sizing clear clip clip-path color column-count column-gap content cursor direction display filter flex-basis flex-direction flex-grow flex-shrink flex-wrap float font-family font-size font-stretch font-style font-variant font-weight grid-auto-columns grid-auto-flow grid-auto-rows grid-template-areas grid-template-columns grid-template-rows height isolation justify-content justify-items justify-self left letter-spacing line-height list-style-image list-style-position list-style-type margin-bottom margin-left margin-right margin-top max-height max-width min-height min-width mix-blend-mode object-fit object-position opacity order outline-color outline-offset outline-style outline-width overflow-wrap overflow-x overflow-y padding-bottom padding-left padding-right padding-top perspective pointer-events position right rotate row-gap scale table-layout text-align text-decoration-color text-decoration-line text-decoration-style text-indent text-overflow text-shadow text-transform top transform transform-origin transform-style transition-delay transition-duration transition-property transition-timing-function translate unicode-bidi user-select vertical-align visibility white-space width will-change word-break word-spacing writing-mode z-index".split(" ");
  const NAMES = { cssFloat: "float", webkitTextFillColor: "-webkit-text-fill-color" };
  const methods = {
    getPropertyPriority: () => "",
    item: (i) => LISTED[i] ?? "",
    setProperty() {
      throw new DOMException("These styles are read-only", "NoModificationAllowedError");
    },
    removeProperty: () => methods.setProperty(),
  };
  function getComputedStyle(el, pseudo) {
    if (!(el instanceof Element)) throw new TypeError("The argument is not an Element");
    const read = (name) => (pseudo && /^::?(before|after)/.test(pseudo) ? (name === "content" ? "none" : "") : (F.computed(el.__h, name) ?? el.style.getPropertyValue(name)));
    const getPropertyValue = (name) => read(String(name).startsWith("--") ? String(name) : String(name).toLowerCase());
    return new Proxy(
      {},
      {
        get(_, key) {
          if (typeof key === "symbol") return key === Symbol.iterator ? LISTED[Symbol.iterator].bind(LISTED) : key === Symbol.toStringTag ? "CSSStyleDeclaration" : undefined;
          if (key === "getPropertyValue") return getPropertyValue;
          if (key === "length") return LISTED.length;
          if (key === "cssText") return "";
          if (key === "parentRule") return null;
          if (Object.hasOwn(methods, key)) return methods[key];
          if (/^\d+$/.test(key)) return LISTED[key];
          const name = NAMES[key] ?? kebab(key).replace(/^(webkit|moz|ms)-/, "-$1-");
          return key in Object.prototype || !F.supports(`(${name}: inherit)`) ? undefined : read(name);
        },
        has: (_, key) => typeof key === "string" && (key in methods || F.supports(`(${NAMES[key] ?? kebab(key)}: inherit)`)),
        set: () => methods.setProperty(),
        ownKeys: () => LISTED,
        getOwnPropertyDescriptor: (_, key) => (LISTED.includes(key) ? { value: read(key), enumerable: true, configurable: true } : undefined),
      },
    );
  }

  // ------------------------------------------------------------ scrolling
  const page = () => document.documentElement;
  const scrolled = new WeakMap();
  const isPage = (el) => el === page() || el === document.body;
  function target(args, x, y, relative) {
    const [a, b] = args;
    const to = a !== null && typeof a === "object" ? a : { left: a, top: b };
    const pick = (v, now) => (v === undefined || !Number.isFinite(+v) ? now : relative ? now + +v : +v);
    return [pick(to.left, x), pick(to.top, y)];
  }
  function scrollElement(el, args, relative) {
    if (isPage(el)) return scrollPage(args, relative);
    const now = scrolled.get(el) ?? [0, 0];
    const wanted = target(args, ...now, relative);
    if (wanted[0] === now[0] && wanted[1] === now[1]) return;
    F.scrollTo(el.__h, ...wanted);
    const g = F.geometry(el.__h);
    const next = g ? [g[12], g[13]] : wanted;
    scrolled.set(el, next);
    if (next[0] !== now[0] || next[1] !== now[1]) announce(el);
  }
  function scrollPage(args, relative) {
    const wanted = target(args, window.scrollX, window.scrollY, relative);
    if (wanted[0] === window.scrollX && wanted[1] === window.scrollY) return;
    const root = page().__h;
    F.scrollTo(root, ...wanted);
    const g = F.geometry(root);
    const [x, y] = g ? [g[12], g[13]] : wanted;
    if (x === window.scrollX && y === window.scrollY) return;
    I.setScroll(x, y);
    announce(document);
  }
  const announced = new Set();
  function announce(el) {
    if (announced.has(el)) return;
    announced.add(el);
    addTimer(() => {
      announced.delete(el);
      el.dispatchEvent(new Event("scroll", { bubbles: el === document }));
      el.dispatchEvent(new Event("scrollend", { bubbles: el === document }));
    }, 0, [], false);
  }
  function scrollIntoView(el, options) {
    const block = options === false ? "end" : (options?.block ?? "start");
    const place = (start, size, room) => (block === "center" ? start + size / 2 - room / 2 : block === "end" ? start + size - room : start);
    for (let up = el.parentElement; up && !isPage(up); up = up.parentElement) {
      const g = F.geometry(up.__h);
      if (!g || g[15] <= g[11] || !/auto|scroll|hidden/.test(F.computed(up.__h, "overflow-y") ?? "")) continue;
      const r = el.getBoundingClientRect();
      if (block === "nearest" && r.top >= g[1] && r.bottom <= g[1] + g[3]) continue;
      scrollElement(up, [undefined, up.scrollTop + place(r.top - g[1] - g[9], r.height, g[11])], false);
    }
    const r = el.getBoundingClientRect();
    if (block === "nearest" && r.top >= 0 && r.bottom <= window.innerHeight) return;
    scrollPage([undefined, window.scrollY + place(r.top, r.height, window.innerHeight)], false);
  }

  // ------------------------------------------------------------- changes
  const watchers = []; // { observer, target, options }
  let watching = false;
  let onChange = null;
  const contains = (outer, h) => {
    while (h && h !== outer) h = F.parent(h);
    return !!h;
  };
  function interested(h, kind, name) {
    let found = null;
    for (const w of watchers) {
      const { options } = w;
      if (!options[kind] || (w.target.__h !== h && !(options.subtree && contains(w.target.__h, h)))) continue;
      if (kind === "attributes" && options.attributeFilter && !options.attributeFilter.includes(name)) continue;
      (found ??= new Map()).set(w.observer, found.get(w.observer) || options[kind + "OldValue"]);
    }
    return found;
  }
  const queue = new Set();
  function report(found, type, h, fields, oldValue = null) {
    for (const [observer, wantsOld] of found) {
      observer._records.push({
        type, target: wrap(h), addedNodes: nodeList([]), removedNodes: nodeList([]), previousSibling: null, nextSibling: null,
        attributeName: null, attributeNamespace: null, ...fields, oldValue: wantsOld ? oldValue : null,
      });
      if (!queue.size) Promise.resolve().then(deliver);
      queue.add(observer);
    }
  }
  function deliver() {
    const observers = [...queue];
    queue.clear();
    for (const observer of observers) {
      const records = observer.takeRecords();
      if (!records.length) continue;
      try {
        observer._cb.call(observer, records, observer);
      } catch (e) {
        I.reportError(e);
      }
    }
  }
  const around = (h) => ({ previousSibling: wrap(F.near(h, 3)), nextSibling: wrap(F.near(h, 2)) });
  const nodes = (handles) => nodeList(handles.map(wrap));
  function watch() {
    if (watching) return;
    watching = true;
    const { insert, detach, setInnerHTML, setText, setAttr, removeAttr } = F;
    const FRAGMENT = 11;
    const leave = (h) => {
      const parent = F.parent(h);
      const found = parent && watchers.length ? interested(parent, "childList") : null;
      if (found) report(found, "childList", parent, { removedNodes: nodes([h]), ...around(h) });
    };
    F.insert = (parent, child, before) => {
      if (F.kind(child) !== FRAGMENT) leave(child);
      const done = insert(parent, child, before);
      const found = done && watchers.length ? interested(parent, "childList") : null;
      if (found) report(found, "childList", parent, { addedNodes: nodes([child]), ...around(child) });
      onChange?.();
      return done;
    };
    F.detach = (h) => {
      leave(h);
      detach(h);
      onChange?.();
    };
    const replace = (h, change) => {
      const found = watchers.length ? interested(h, "childList") : null;
      const removed = found && F.children(h);
      change();
      if (found) report(found, "childList", h, { removedNodes: nodes(removed), addedNodes: nodes(F.children(h)) });
      onChange?.();
    };
    F.setInnerHTML = (h, html) => replace(h, () => setInnerHTML(h, html));
    F.setText = (h, text) => {
      const kind = F.kind(h);
      if (kind !== 3 && kind !== 8) return replace(h, () => setText(h, text));
      const found = watchers.length ? interested(h, "characterData") : null;
      const old = found && F.text(h);
      setText(h, text);
      if (found) report(found, "characterData", h, {}, old);
      onChange?.();
    };
    const attribute = (h, name, change) => {
      const found = watchers.length ? interested(h, "attributes", name) : null;
      const old = found && (F.attr(h, name) ?? null);
      change();
      if (found) report(found, "attributes", h, { attributeName: name }, old);
      onChange?.();
    };
    F.setAttr = (h, name, value) => attribute(h, name, () => setAttr(h, name, value));
    F.removeAttr = (h, name) => {
      if (F.attr(h, name) != null) attribute(h, name, () => removeAttr(h, name));
    };
  }
  class MutationObserver {
    constructor(cb) {
      if (typeof cb !== "function") throw new TypeError("The callback is not a function");
      this._cb = cb;
      this._records = [];
    }
    observe(target, options = {}) {
      if (!(target instanceof Node)) throw new TypeError("The target is not a Node");
      const o = { ...options };
      if (o.attributes === undefined && (o.attributeOldValue || o.attributeFilter)) o.attributes = true;
      if (o.characterData === undefined && o.characterDataOldValue) o.characterData = true;
      if (!o.childList && !o.attributes && !o.characterData) throw new TypeError("Nothing to observe");
      o.attributesOldValue = o.attributeOldValue;
      watch();
      const known = watchers.find((w) => w.observer === this && w.target === target);
      if (known) known.options = o;
      else watchers.push({ observer: this, target, options: o });
    }
    disconnect() {
      this._records = [];
      for (let i = watchers.length; i--; ) if (watchers[i].observer === this) watchers.splice(i, 1);
    }
    takeRecords() {
      return this._records.splice(0);
    }
  }

  // --------------------------------------------------------------- sizes
  // Sizes are looked at again a frame after something changed.
  const sized = new Set();
  let looking = false;
  function look() {
    if (looking || !sized.size) return;
    looking = true;
    addTimer(() => {
      looking = false;
      for (const observer of [...sized]) observer._look();
    }, 16, [], false);
  }
  const px = (h, name) => parseFloat(F.computed(h, name)) || 0;
  // Reports per observer, so that a page growing in response ends.
  const MOST_REPORTS = 200;
  class ResizeObserver {
    constructor(cb) {
      if (typeof cb !== "function") throw new TypeError("The callback is not a function");
      this._cb = cb;
      this._sizes = new Map();
      this._left = MOST_REPORTS;
    }
    observe(target, { box = "content-box" } = {}) {
      if (!(target instanceof Element)) throw new TypeError("The target is not an Element");
      if (this._sizes.has(target)) return;
      this._sizes.set(target, { box, seen: null });
      sized.add(this);
      watch();
      onChange = look;
      look();
    }
    unobserve(target) {
      this._sizes.delete(target);
    }
    disconnect() {
      this._sizes.clear();
      sized.delete(this);
    }
    _look() {
      const entries = [];
      for (const [target, state] of this._sizes) {
        const h = target.__h;
        const g = F.geometry(h) ?? new Array(16).fill(0);
        const left = g[6] && px(h, "padding-left");
        const top = g[7] && px(h, "padding-top");
        const inline = Math.max(0, g[6] - left - (g[6] && px(h, "padding-right") + px(h, "border-left-width") + px(h, "border-right-width")));
        const block = Math.max(0, g[7] - top - (g[7] && px(h, "padding-bottom") + px(h, "border-top-width") + px(h, "border-bottom-width")));
        const seen = state.box === "border-box" ? `${g[6]},${g[7]}` : `${inline},${block}`;
        if (seen === (state.seen ?? "0,0") && state.seen !== null) continue;
        state.seen = seen;
        const ratio = window.devicePixelRatio;
        entries.push({
          target,
          contentRect: new DOMRect(left, top, inline, block),
          contentBoxSize: [{ inlineSize: inline, blockSize: block }],
          borderBoxSize: [{ inlineSize: g[6], blockSize: g[7] }],
          devicePixelContentBoxSize: [{ inlineSize: Math.round(inline * ratio), blockSize: Math.round(block * ratio) }],
        });
      }
      if (!entries.length || this._left-- <= 0) return;
      try {
        this._cb.call(this, entries, this);
      } catch (e) {
        I.reportError(e);
      }
    }
  }

  // -------------------------------------------------------------- text
  // The text as it is shown: without what is hidden, with a line break
  // around blocks and a tab between cells.
  const SILENT = new Set(["script", "style", "noscript", "template", "head", "title", "meta", "link", "canvas", "video", "audio", "iframe", "object", "select", "textarea", "svg"]);
  function innerText(root) {
    const shown = (el) => (SILENT.has(el.localName) ? "none" : F.computed(el.__h, "display") || BLOCKS.has(el.localName) && "block" || "inline");
    // What a browser does for elements that are not shown.
    if (!root.isConnected || shown(root) === "none") return root.textContent;
    let out = "";
    let breaks = 0;
    let space = false;
    const add = (text) => {
      if (out && breaks) out += "\n".repeat(breaks);
      else if (space && out && !/\s$/.test(out)) out += " ";
      breaks = 0;
      space = false;
      out += text;
    };
    // Frames: the next child to visit, and what to do at the end.
    const stack = [[root.firstChild, null, F.computed(root.__h, "white-space")]];
    while (stack.length) {
      const frame = stack[stack.length - 1];
      const node = frame[0];
      if (!node) {
        stack.pop();
        frame[1]?.();
        continue;
      }
      frame[0] = node.nextSibling;
      if (node.nodeType === 3) {
        const pre = /^(pre|break)/.test(frame[2]);
        const text = pre ? node.data : node.data.replace(/[ \t\n\r]+/g, " ");
        if (pre) {
          if (text) add(text);
          continue;
        }
        if (text.startsWith(" ")) space = true;
        if (text.trim()) {
          add(text.trim());
          space = text.endsWith(" ");
        }
        continue;
      }
      if (node.nodeType !== 1) continue;
      if (node.localName === "br") {
        out += "\n";
        space = false;
        continue;
      }
      const display = shown(node);
      if (display === "none") continue;
      const cell = display === "table-cell";
      const block = !cell && !/^(inline|contents|ruby)/.test(display);
      const lines = node.localName === "p" ? 2 : 1;
      if (block) breaks = Math.max(breaks, lines);
      const after = () => {
        if (block) breaks = Math.max(breaks, lines);
        else if (cell && node.nextElementSibling) {
          out += "\t";
          space = false;
        }
      };
      stack.push([node.firstChild, after, F.computed(node.__h, "white-space")]);
    }
    return out;
  }
  const BLOCKS = new Set("address article aside blockquote body dd details dialog div dl dt fieldset figcaption figure footer form h1 h2 h3 h4 h5 h6 header hr html li main nav ol p pre section table tr ul".split(" "));

  I.provide("view", {
    innerText,
    getComputedStyle, scrollElement, scrollPage, scrollIntoView, MutationObserver, ResizeObserver, watch,
    position: (el) => scrolled.get(el) ?? [0, 0],
    has: (el) => scrolled.has(el),
  });
});
