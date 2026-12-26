// Shadow roots, slots, dialogs, popovers and frames. Loaded into a page the
// first time a script uses one of them.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, wrap, document, window, Event, DocumentFragment, wrappers, nodeList, addTimer, chunk } = I;

  // -------------------------------------------------------- shadow roots
  const modes = new WeakMap();
  const sheetsOf = new WeakMap();
  // Constructed style sheets by the roots that use them.
  const users = new Map();

  function applySheets(root) {
    const css = (sheetsOf.get(root) ?? [])
      .filter((sheet) => !sheet.disabled)
      .map((sheet) => [...sheet.cssRules].map((rule) => rule.cssText).join("\n"))
      .join("\n");
    F.adoptStyles(root.__h, css);
  }
  function adopt(root, sheets) {
    for (const sheet of sheetsOf.get(root) ?? []) users.get(sheet)?.delete(root);
    const list = [...sheets];
    for (const sheet of list) {
      if (!users.has(sheet)) users.set(sheet, new Set());
      users.get(sheet).add(root);
    }
    // Pages also add with `push`, which nothing tells us about otherwise.
    const watched = new Proxy(list, {
      set(target, key, value) {
        target[key] = value;
        if (key !== "length") {
          if (value && !users.has(value)) users.set(value, new Set());
          users.get(value)?.add(root);
        }
        applySheets(root);
        return true;
      },
    });
    sheetsOf.set(root, watched);
    applySheets(root);
  }
  const sheetChanged = (sheet) => users.get(sheet)?.forEach(applySheets);

  class ShadowRoot extends DocumentFragment {
    get host() {
      return wrap(F.shadowHost(this.__h));
    }
    get mode() {
      return modes.get(this)?.mode ?? "open";
    }
    get delegatesFocus() {
      return !!modes.get(this)?.delegatesFocus;
    }
    get slotAssignment() {
      return "named";
    }
    get innerHTML() {
      return F.innerHTML(this.__h);
    }
    set innerHTML(html) {
      F.setInnerHTML(this.__h, String(html ?? ""));
      slotsMayChange(this.__h);
    }
    setHTMLUnsafe(html) {
      this.innerHTML = html;
    }
    getHTML() {
      return this.innerHTML;
    }
    get activeElement() {
      return I.within(I.activeElement(), this);
    }
    elementFromPoint(x, y) {
      return I.within(wrap(F.elementAt(x, y)), this);
    }
    get styleSheets() {
      return nodeList(this.querySelectorAll("style").map((el) => el.sheet));
    }
    get adoptedStyleSheets() {
      return sheetsOf.get(this) ?? (adopt(this, []), sheetsOf.get(this));
    }
    set adoptedStyleSheets(sheets) {
      adopt(this, sheets);
    }
    cloneNode() {
      throw new DOMException("A shadow root cannot be copied", "NotSupportedError");
    }
  }
  // `h` is the shadow root the parser or `attachShadow` made.
  function rootAt(h) {
    const root = wrap(h);
    if (root && !(root instanceof ShadowRoot)) Object.setPrototypeOf(root, ShadowRoot.prototype);
    return root;
  }
  const CAN_HOST = /^(article|aside|blockquote|body|div|footer|h[1-6]|header|main|nav|p|section|span|.*-.*)$/;
  function attachShadow(host, init) {
    if (!init || !/^(open|closed)$/.test(init.mode)) throw new TypeError("attachShadow needs a mode");
    if (!CAN_HOST.test(host.localName)) throw new DOMException(`A <${host.localName}> cannot have a shadow root`, "NotSupportedError");
    const known = F.shadowRoot(host.__h);
    if (known) {
      // One written in the page is handed over empty, once.
      const root = rootAt(known);
      if (modes.has(root)) throw new DOMException("The element has a shadow root already", "NotSupportedError");
      modes.set(root, { ...init });
      root.replaceChildren();
      return root;
    }
    const root = document.createDocumentFragment();
    if (!F.attachShadow(host.__h, root.__h)) throw new DOMException("The element cannot have a shadow root", "NotSupportedError");
    modes.set(root, { ...init });
    return rootAt(root.__h);
  }
  function shadowRoot(host) {
    const root = rootAt(F.shadowRoot(host.__h));
    return root?.mode === "closed" ? null : root;
  }

  // --------------------------------------------------------------- slots
  function assigned(slot, { flatten = false } = {}) {
    const nodes = F.assigned(slot.__h).map(wrap);
    if (!flatten) return nodes;
    const out = [];
    const todo = (nodes.length ? nodes : [...slot.childNodes]).reverse();
    while (todo.length) {
      const node = todo.pop();
      if (node.localName === "slot" && node.getRootNode() instanceof ShadowRoot) {
        const inner = F.assigned(node.__h).map(wrap);
        todo.push(...(inner.length ? inner : [...node.childNodes]).reverse());
      } else out.push(node);
    }
    return out;
  }
  // The slot of an open or closed shadow tree that shows a node.
  function slotOf(node, open = false) {
    const host = node.parentNode;
    const h = host && F.shadowRoot(host.__h);
    if (!h || (open && rootAt(h).mode === "closed")) return null;
    const name = (node.nodeType === 1 && node.getAttribute("slot")) || "";
    return rootAt(h).querySelectorAll("slot").find((slot) => (slot.getAttribute("name") ?? "") === name) ?? null;
  }
  // Slots whose nodes changed hear about it at the end of the task.
  const seen = new WeakMap();
  const dueSlots = new Set();
  function slotsMayChange(h) {
    const root = F.shadowRoot(h) || h;
    if (!F.shadowHost(root)) return;
    for (const slot of F.query(root, "slot", false).map(wrap)) {
      const now = F.assigned(slot.__h).join();
      if ((seen.get(slot) ?? "") === now) continue;
      seen.set(slot, now);
      if (!dueSlots.size) {
        queueMicrotask(() => {
          const slots = [...dueSlots];
          dueSlots.clear();
          for (const slot of slots) slot.dispatchEvent(new Event("slotchange", { bubbles: true }));
        });
      }
      dueSlots.add(slot);
    }
  }

  // ------------------------------------------------- dialogs & popovers
  // What is on top of the page, in the order it opened.
  const top = [];
  const onTop = (el, on) => {
    const at = top.indexOf(el);
    if (at >= 0) top.splice(at, 1);
    if (on) top.push(el);
  };
  const later = (fn) => addTimer(fn, 0, [], false);
  const toggled = (el, oldState, newState, type = "toggle") => {
    const event = new Event(type, { cancelable: type === "beforetoggle" && newState === "open" });
    return el.dispatchEvent(Object.assign(event, { oldState, newState }));
  };
  const returnValues = new WeakMap();
  const dialog = {
    show(el, modal) {
      if (el.hasAttribute("open")) {
        if (modal === el.hasAttribute("data-modal")) return;
        throw new DOMException("The dialog is open already", "InvalidStateError");
      }
      if (modal && !el.isConnected) throw new DOMException("The dialog is not in the page", "InvalidStateError");
      if (!toggled(el, "closed", "open", "beforetoggle")) return;
      el.setAttribute("open", "");
      if (modal) {
        el.setAttribute("data-modal", "");
        onTop(el, true);
      }
      later(() => toggled(el, "closed", "open"));
      (el.querySelector("[autofocus]") ?? el.querySelector("button,[href],input,select,textarea,[tabindex]"))?.focus();
    },
    close(el, value) {
      if (value !== undefined) returnValues.set(el, String(value));
      if (!el.hasAttribute("open")) return;
      toggled(el, "open", "closed", "beforetoggle");
      el.removeAttribute("open");
      el.removeAttribute("data-modal");
      onTop(el, false);
      later(() => {
        toggled(el, "open", "closed");
        el.dispatchEvent(new Event("close"));
      });
    },
    value: (el) => returnValues.get(el) ?? "",
    setValue: (el, value) => returnValues.set(el, String(value)),
  };
  const SHOWN = "data-popover-open";
  const popover = {
    show(el) {
      if (!el.hasAttribute("popover")) throw new DOMException("The element is not a popover", "NotSupportedError");
      if (el.hasAttribute(SHOWN) || !toggled(el, "closed", "open", "beforetoggle")) return;
      if (el.getAttribute("popover") !== "manual") {
        for (const other of [...top]) if (other.hasAttribute(SHOWN) && other.getAttribute("popover") !== "manual" && !other.contains(el)) popover.hide(other);
      }
      el.setAttribute(SHOWN, "");
      onTop(el, true);
      later(() => toggled(el, "closed", "open"));
    },
    hide(el) {
      if (!el.hasAttribute(SHOWN)) return;
      toggled(el, "open", "closed", "beforetoggle");
      el.removeAttribute(SHOWN);
      onTop(el, false);
      later(() => toggled(el, "open", "closed"));
    },
    toggle(el, force) {
      const open = typeof force === "object" ? force?.force : force;
      const want = open ?? !el.hasAttribute(SHOWN);
      if (want) popover.show(el);
      else popover.hide(el);
      return want;
    },
  };
  // What a click does to dialogs, popovers and disclosures.
  function clicked(path) {
    const is = (test) => path.find((n) => n.nodeType === 1 && test(n));
    const summary = is((n) => n.localName === "summary");
    const details = summary?.parentNode;
    if (details?.localName === "details" && details.children.find((c) => c.localName === "summary") === summary) {
      const control = is((n) => /^(a|button|input|select|textarea)$/.test(n.localName));
      if (!control || !summary.contains(control)) details.open = !details.open;
    }
    const button = is((n) => n.localName === "button" || n.localName === "input");
    const target = (name) => document.getElementById(button?.getAttribute(name) ?? "");
    const pop = target("popovertarget");
    if (pop) popover[button.getAttribute("popovertargetaction") || "toggle"]?.(pop);
    const other = target("commandfor");
    const command = other && button.getAttribute("command");
    if (command === "show-modal") dialog.show(other, true);
    else if (command === "close" || command === "request-close") dialog.close(other, button.getAttribute("value") ?? undefined);
    else if (command?.endsWith("-popover")) popover[command.split("-")[0]]?.(other);
    if (!pop && !other) {
      for (const el of [...top]) {
        if (el.hasAttribute(SHOWN) && el.getAttribute("popover") !== "manual" && !path.includes(el)) popover.hide(el);
      }
    }
  }
  function escape() {
    const el = top.at(-1);
    if (!el) return;
    if (el.hasAttribute(SHOWN)) return popover.hide(el);
    if (el.dispatchEvent(new Event("cancel", { cancelable: true }))) dialog.close(el);
  }
  const opened = (el, open) => later(() => toggled(el, open ? "closed" : "open", open ? "open" : "closed"));

  // -------------------------------------------------------------- frames
  // A frame's document can be read and changed. Its scripts do not run.
  const frames = new WeakMap();
  const waiting = new Set();
  function setDocument(state, html) {
    const parsed = new (chunk("webapis").DOMParser)().parseFromString(html, "text/html");
    Object.defineProperty(parsed, "defaultView", { value: state.window, configurable: true });
    state.document = parsed;
    let written = null;
    Object.assign(parsed, {
      open: () => ((written = ""), parsed),
      write: (...parts) => {
        if (written === null) written = "";
        written += parts.join("");
        const next = new (chunk("webapis").DOMParser)().parseFromString(written, "text/html");
        parsed.replaceChildren(...next.childNodes);
      },
      close: () => (written = null),
    });
  }
  function frameWindow(state) {
    const events = new I.EventTarget();
    const own = {
      get window() { return state.window; },
      get self() { return state.window; },
      get document() { return state.document; },
      get location() { return state.location; },
      parent: window,
      top: window,
      frames: [],
      length: 0,
      closed: false,
      name: state.el.getAttribute("name") ?? "",
      get frameElement() { return state.el; },
      addEventListener: (...args) => events.addEventListener(...args),
      removeEventListener: (...args) => events.removeEventListener(...args),
      dispatchEvent: (event) => events.dispatchEvent(event),
      postMessage(data) {
        const copy = structuredClone(data);
        later(() => events.dispatchEvent(new (chunk("webapis").MessageEvent)("message", { data: copy, origin: window.origin, source: window })));
      },
    };
    // Its own names, and the built-in ones of the page.
    const shared = (key) => typeof key === "string" && /^([A-Z].*|console|fetch|crypto|performance|navigator|screen|localStorage|sessionStorage|(set|clear)(Timeout|Interval)|(request|cancel)AnimationFrame|getComputedStyle|matchMedia|parseInt|parseFloat|isNaN|eval)$/.test(key) && key in globalThis;
    return new Proxy(own, {
      get: (target, key) => (key in target || !shared(key) ? target[key] : globalThis[key]),
      has: (target, key) => key in target || shared(key),
    });
  }
  function frame(el) {
    let state = frames.get(el);
    if (!state) {
      frames.set(el, (state = { el, source: null, foreign: false, location: { href: "about:blank", origin: "null", pathname: "blank", protocol: "about:", search: "", hash: "", host: "", hostname: "", replace() {}, assign() {}, reload() {} } }));
      state.window = frameWindow(state);
      setDocument(state, "");
    }
    return state;
  }
  function loaded(el) {
    later(() => el.dispatchEvent(new Event("load")));
  }
  function loadFrame(el) {
    const srcdoc = el.getAttribute("srcdoc");
    const src = el.getAttribute("src");
    const source = srcdoc !== null ? "srcdoc:" + srcdoc : (src ?? "");
    const state = frame(el);
    if (state.source === source) return;
    state.source = source;
    state.foreign = false;
    if (srcdoc !== null) {
      state.location = { ...state.location, href: "about:srcdoc", pathname: "srcdoc" };
      setDocument(state, srcdoc);
      return loaded(el);
    }
    const url = src && F.resolve(src, null);
    if (!url || !/^https?:/.test(url)) return loaded(el);
    const at = new URL(url);
    if (at.origin !== window.origin) {
      state.foreign = true;
      return loaded(el);
    }
    fetch(url).then(async (response) => {
      const html = await response.text();
      if (state.source !== source) return;
      const { href, origin, pathname, protocol, search, hash, host, hostname } = new URL(response.url || url);
      state.location = { ...state.location, href, origin, pathname, protocol, search, hash, host, hostname };
      setDocument(state, html);
      el.dispatchEvent(new Event("load"));
    }, () => loaded(el));
  }
  // Links scripts wait for: what each names, and the requests for those.
  const named = new WeakMap();
  const requests = new Map();
  function arrived(id, worked) {
    const done = requests.get(id);
    requests.delete(id);
    done?.(worked);
  }
  // Tells a link that its file is there, if anything will hear of it. The
  // others are only loaded for screenshots and the layout.
  function loadLink(el) {
    later(() => {
      if (!el.isConnected || !(I.listens(el, "load") || I.listens(el, "error"))) return;
      const kind = ["stylesheet", "preload", "modulepreload", "prefetch"].find((rel) => el.relList.contains(rel));
      const url = el.getAttribute("href") && el.href;
      const name = `${kind} ${url}`;
      if (!kind || !url || named.get(el) === name) return;
      named.set(el, name);
      const done = (worked) => named.get(el) === name && el.dispatchEvent(new Event(worked ? "load" : "error"));
      // Nobody comes back to use what is only for the next page.
      if (kind === "prefetch") done(true);
      else requests.set(F.loadLink(url, kind === "stylesheet" || (kind === "preload" && el.as === "style")), done);
    });
  }

  // Loads the frames and links that entered the page or name something else.
  function checkFrames(el) {
    if (el) waiting.add(el);
    for (const el of [...waiting]) {
      if (!el.isConnected) continue;
      waiting.delete(el);
      if (el.localName === "link") loadLink(el);
      else loadFrame(el);
    }
    return waiting.size;
  }

  I.provide("elements", {
    ShadowRoot, attachShadow, shadowRoot, rootAt, assigned, slotOf, slotsMayChange, sheetChanged, adopt,
    adopted: (root) => sheetsOf.get(root),
    dialog, popover, clicked, escape, opened, frame, checkFrames, arrived,
  });
});
