// Developer tools inside a page: evaluates scripts, hands out references to
// objects, describes nodes, and turns raw mouse and key input into what a
// user would cause. Loaded only into pages driven over the Chrome DevTools
// Protocol, whose names and shapes it uses. `inspect.rs` calls it.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, wrap, document, window, location, chunk, Node, Event, MouseEvent, PointerEvent, KeyboardEvent, InputEvent, UIEvent, stripHash } = I;
  // Kept from before any page script runs, which could replace them.
  const { stringify, parse } = JSON;
  const { apply } = Reflect;
  const { then } = Promise.prototype;
  const resolve = Promise.resolve.bind(Promise);
  const { getOwnPropertyDescriptor, getPrototypeOf, defineProperty } = Object;
  const ownKeys = Reflect.ownKeys;
  const epoch = () => Date.now();

  // References to objects of the page, which keep them alive.
  const MOST_OBJECTS = 50_000;
  // Of those, how many belong to console messages. The oldest go first.
  const MOST_LOGGED = 1000;
  const MOST_PROPERTIES = 10_000;
  const MOST_FRAMES = 100;
  // As in browsers, about 5 MB of text for each origin.
  const MOST_STORED = 5 * 1024 * 1024;

  let setup = null;
  const event = (method, params) => F.event(method, stringify(params));
  const note = (kind, details = {}) => F.note(kind, stringify(details));
  class ProtocolError extends Error {
    constructor(message, code = -32000) {
      super(message);
      this.code = code;
    }
  }

  // ------------------------------------------------- frames & contexts
  // Every world of a frame shares its global object, but has its own id.
  let lastContext = 0;
  const contexts = new Map();
  let main = null;
  // Child frames by their element.
  const frames = new Map();

  function addContext(frame, name, isDefault) {
    const context = { id: ++lastContext, frame, name, isDefault };
    contexts.set(context.id, context);
    frame.contexts.push(context);
    return context;
  }
  const contextInfo = ({ id, frame, name, isDefault }) => ({
    id,
    origin: originOf(frame),
    name,
    uniqueId: `${frame.id}.${id}`,
    auxData: { isDefault, type: isDefault ? "default" : "isolated", frameId: frame.id },
  });
  const announce = (context) => event("Runtime.executionContextCreated", { context: contextInfo(context) });
  const urlOf = (frame) => (frame === main ? location.href : frame.state.foreign ? frame.el.src : frame.state.location.href);
  const originOf = (frame) => {
    const origin = F.urlParts(urlOf(frame))?.[8];
    return !origin || origin === "null" ? "://" : origin;
  };
  const documentOf = (frame) => (frame === main ? document : frame.state.document);
  function frameInfo(frame) {
    const info = {
      id: frame.id,
      loaderId: frame.loader,
      url: stripHash(urlOf(frame)),
      domainAndRegistry: "",
      securityOrigin: originOf(frame),
      securityOriginDetails: { isLocalhost: false },
      mimeType: "text/html",
      secureContextType: window.isSecureContext ? "Secure" : "InsecureScheme",
      crossOriginIsolatedContextType: "NotIsolated",
      gatedAPIFeatures: [],
    };
    const hash = urlOf(frame).slice(info.url.length);
    if (hash) info.urlFragment = hash;
    if (frame !== main) {
      info.parentId = main.id;
      info.name = frame.el.getAttribute("name") ?? "";
    }
    return info;
  }
  function contextFor(params, name = "contextId") {
    const id = params[name];
    if (params.uniqueContextId !== undefined) {
      for (const context of contexts.values()) if (contextInfo(context).uniqueId === params.uniqueContextId) return context;
      throw new ProtocolError("uniqueContextId not found");
    }
    const context = id === undefined ? main.contexts[0] : contexts.get(id);
    if (!context) throw new ProtocolError("Cannot find context with specified id");
    return context;
  }
  function frameFor(id) {
    if (id === undefined || id === main.id) return main;
    for (const frame of frames.values()) if (frame.id === id) return frame;
    throw new ProtocolError("No frame for given id found");
  }
  const lifecycle = (frame, name) => note("lifecycle", { frameId: frame.id, loaderId: frame.loader, name });

  function dropContexts(frame) {
    for (const { id } of frame.contexts) {
      contexts.delete(id);
      for (const [key, object] of objects) if (object.context.id === id) objects.delete(key);
      event("Runtime.executionContextDestroyed", { executionContextId: id, executionContextUniqueId: `${frame.id}.${id}` });
    }
    frame.contexts = [];
  }
  // A frame shows another document.
  function commit(frame) {
    if (!frames.has(frame.el) || frame.document === frame.state.document) return;
    frame.document = frame.state.document;
    frame.loader = nextId();
    frame.scope = null;
    dropContexts(frame);
    event("Page.frameNavigated", { frame: frameInfo(frame), type: "Navigation" });
    announce(addContext(frame, "", true));
    for (const name of setup.worlds) announce(addContext(frame, name, false));
    settleFrame(frame);
    // Pages and tools write into frames, too.
    const { close } = frame.document;
    frame.document.close = () => {
      close();
      settleFrame(frame);
    };
  }
  function settleFrame(frame) {
    for (const name of ["init", "DOMContentLoaded", "load", "networkAlmostIdle", "networkIdle"]) lifecycle(frame, name);
    event("Page.frameStoppedLoading", { frameId: frame.id });
  }
  let ids = 0;
  const nextId = () => setup.frameId.slice(0, 20) + (setup.firstContext + ++ids).toString(16).toUpperCase().padStart(12, "0");
  let framesSeen = 0;
  function syncFrames(now) {
    const at = I.now();
    if (!now && at - framesSeen < 50) return;
    framesSeen = at;
    const found = F.query(document.__h, "iframe", false).slice(0, MOST_FRAMES).map(wrap);
    if (!found.length && !frames.size) return;
    for (const [el, frame] of frames) {
      if (found.includes(el)) continue;
      dropContexts(frame);
      frames.delete(el);
      event("Page.frameDetached", { frameId: frame.id, reason: "remove" });
    }
    const elements = chunk("elements");
    for (const el of found) {
      if (frames.has(el)) continue;
      const frame = { id: nextId(), el, contexts: [], document: null, scope: null, loader: "", state: elements.frame(el) };
      frames.set(el, frame);
      event("Page.frameAttached", { frameId: frame.id, parentFrameId: main.id });
      event("Page.frameStartedLoading", { frameId: frame.id });
      el.addEventListener("load", () => commit(frame));
      elements.checkFrames(el);
      if (el.getAttribute("srcdoc") !== null) commit(frame);
    }
  }
  const frameOfDocument = (doc) => {
    if (doc === document) return main;
    for (const frame of frames.values()) if (frame.state.document === doc) return frame;
    return null;
  };

  // What scripts evaluated in a child frame find under the names of the
  // global object.
  const INSIDE = "(function () { with (arguments[0]) { return eval(arguments[1]); } })";
  function scopeOf(frame) {
    const own = frame.state.window;
    // Scripts also use `eval` as a function of the window.
    if (!frame.scope) own.eval = (source) => (typeof source === "string" ? F.run(INSIDE, "")(frame.scope, source) : source);
    const themselves = new Set(["window", "self", "globalThis", "frames"]);
    return (frame.scope ??= new Proxy(own, {
      // The `eval` of the language is the one that sees this scope.
      has: (target, key) => typeof key === "string" && key !== "eval" && (themselves.has(key) || key in target),
      get: (target, key) => (key === Symbol.unscopables ? undefined : themselves.has(key) ? own : target[key]),
    }));
  }

  // --------------------------------------------------- remote objects
  const objects = new Map();
  let lastObject = 0;
  const logged = [];
  function keep(value, context, group) {
    if (objects.size >= MOST_OBJECTS) throw new ProtocolError("Too many objects are in use. Release some first");
    const id = `${context.id}.${++lastObject}`;
    objects.set(id, { value, context, group });
    return id;
  }
  function find(id) {
    const object = objects.get(id);
    if (!object) throw new ProtocolError("Could not find object with given id");
    return object;
  }
  const attempt = (get, otherwise) => {
    try {
      return get() ?? otherwise;
    } catch {
      return otherwise;
    }
  };
  function subtypeOf(value) {
    if (value === null) return "null";
    if (Array.isArray(value)) return "array";
    if (value instanceof Node) return "node";
    if (value instanceof Error) return "error";
    if (value instanceof Promise) return "promise";
    if (value instanceof Map) return "map";
    if (value instanceof Set) return "set";
    if (value instanceof Date) return "date";
    if (value instanceof RegExp) return "regexp";
    if (value instanceof WeakMap) return "weakmap";
    if (value instanceof WeakSet) return "weakset";
    if (value instanceof ArrayBuffer) return "arraybuffer";
    if (value instanceof DataView) return "dataview";
    if (ArrayBuffer.isView(value)) return "typedarray";
    return undefined;
  }
  const classOf = (value) => attempt(() => (value === window ? "Window" : value.constructor?.name), "Object") || "Object";
  // An error the way V8 writes it, with its stack.
  function errorText(error) {
    const name = attempt(() => String(error.name), "Error");
    const message = attempt(() => String(error.message), "");
    const head = message ? `${name}: ${message}` : name;
    const stack = attempt(() => String(error.stack ?? ""), "").trimEnd();
    if (!stack) return head;
    // Pages and tools also set stacks that have the message in them.
    return /^\s*at /.test(stack) ? `${head}\n${stack}` : stack;
  }
  function describe(value, subtype) {
    switch (subtype) {
      case "node": {
        if (value.nodeType !== 1) return value.nodeName;
        const names = value.className ? "." + value.className.trim().split(/\s+/).join(".") : "";
        return value.localName + (value.id ? `#${value.id}` : "") + names;
      }
      case "error":
        return errorText(value);
      case "array":
        return `Array(${value.length})`;
      case "map":
      case "set":
        return `${classOf(value)}(${value.size})`;
      case "typedarray":
        return `${classOf(value)}(${value.length})`;
      case "date":
      case "regexp":
        return String(value);
      default:
        return classOf(value);
    }
  }
  const unserializable = (n) => (Object.is(n, -0) ? "-0" : Number.isFinite(n) ? undefined : String(n));
  const clip = (text, most) => (text.length > most ? text.slice(0, most - 1) + "…" : text);

  function remote(value, context, { byValue, group, preview } = {}) {
    const type = typeof value;
    switch (type) {
      case "undefined":
        return { type };
      case "boolean":
      case "string":
        return { type, value };
      case "number": {
        const special = unserializable(value);
        return special ? { type, unserializableValue: special, description: special } : { type, value, description: String(value) };
      }
      case "bigint":
        return { type, unserializableValue: `${value}n`, description: `${value}n` };
      case "symbol":
        return { type, description: String(value), objectId: keep(value, context, group) };
    }
    if (value === null) return { type: "object", subtype: "null", value };
    if (byValue) return { type, value: type === "function" ? {} : value };
    const object = { type, className: "Function", description: "" };
    if (type === "function") object.description = attempt(() => Function.prototype.toString.call(value), "function");
    else {
      const subtype = attempt(() => subtypeOf(value), undefined);
      if (subtype) object.subtype = subtype;
      object.className = classOf(value);
      object.description = attempt(() => describe(value, subtype), "Object");
    }
    object.objectId = keep(value, context, group);
    if (preview && type === "object") object.preview = attempt(() => previewOf(value, object), undefined);
    return object;
  }
  function previewOf(value, { type, subtype, description }) {
    const most = subtype === "array" ? 100 : 5;
    const properties = [];
    const keys = Object.keys(value);
    for (const name of keys.slice(0, most)) {
      const v = value[name];
      const kind = typeof v;
      const property = { name, type: kind, value: "" };
      if (kind === "object") {
        const sub = subtypeOf(v);
        if (sub) property.subtype = sub;
        property.value = v === null ? "null" : clip(describe(v, sub), 100);
      } else if (kind !== "function") property.value = clip(String(v), 100);
      properties.push(property);
    }
    return { type, subtype, description, overflow: keys.length > most, properties };
  }

  // ------------------------------------------------------------- errors
  function stackOf(text) {
    const callFrames = [];
    for (const line of text.split("\n")) {
      const at = /^\s*at (?:(.*?) \()?(.*?)(?::(\d+))?(?::(\d+))?\)?$/.exec(line);
      // Clients count one frame for each line that starts like this.
      if (!at || callFrames.length >= 50) continue;
      callFrames.push({
        functionName: !at[1] || at[1] === "<anonymous>" || at[1] === "<eval>" ? "" : at[1],
        scriptId: "0",
        url: at[2] === "native" ? "" : at[2],
        lineNumber: Math.max(0, (at[3] ?? 1) - 1),
        columnNumber: Math.max(0, (at[4] ?? 1) - 1),
      });
    }
    return callFrames.length ? { callFrames } : undefined;
  }
  let exceptions = 0;
  function exceptionDetails(error, context, rejected = false) {
    const stackTrace = error instanceof Error ? stackOf(attempt(() => String(error.stack), "")) : undefined;
    const at = stackTrace?.callFrames[0];
    return {
      exceptionId: ++exceptions,
      text: rejected ? "Uncaught (in promise)" : "Uncaught",
      lineNumber: at?.lineNumber ?? 0,
      columnNumber: at?.columnNumber ?? 0,
      scriptId: "0",
      url: at?.url,
      stackTrace,
      exception: remote(error, context, { preview: true }),
      executionContextId: context.id,
    };
  }
  function thrown(error, rejected) {
    const details = exceptionDetails(error, main.contexts[0], rejected);
    if (details.exception.objectId) remember(details.exception.objectId);
    event("Runtime.exceptionThrown", { timestamp: epoch(), exceptionDetails: details });
  }
  // References nobody asked for, so nobody releases them.
  function remember(id) {
    logged.push(id);
    if (logged.length > MOST_LOGGED) objects.delete(logged.shift());
  }

  // --------------------------------------------------------- evaluation
  const SOURCE_URL = /\/\/[#@] sourceURL=(\S*?)\s*$/m;
  function run(source, context) {
    const name = SOURCE_URL.exec(source.slice(-2000))?.[1] ?? "";
    if (context.frame === main) return F.run(source, name);
    // A direct `eval` sees the names around it.
    return F.run(INSIDE, name)(scopeOf(context.frame), source);
  }
  const respond = (id, result) => {
    let json;
    try {
      json = stringify(result);
    } catch (error) {
      if (error instanceof ProtocolError) throw error;
      return refuse(id, new ProtocolError("Object reference chain is too long"));
    }
    F.reply(id, true, json);
  };
  const refuse = (id, error) => {
    const known = error instanceof ProtocolError;
    F.reply(id, false, stringify({ code: known ? error.code : -32000, message: known ? error.message : attempt(() => String(error), "failed") }));
  };
  // Answers with a value, or with what came of a promise.
  function conclude(id, params, context, compute) {
    const options = { byValue: params.returnByValue, group: params.objectGroup, preview: params.generatePreview };
    const succeed = (value) => {
      try {
        respond(id, { result: remote(value, context, options) });
      } catch (error) {
        refuse(id, error);
      }
    };
    const fail = (error, rejected) => {
      try {
        const details = exceptionDetails(error, context, rejected);
        respond(id, { result: details.exception, exceptionDetails: details });
      } catch (problem) {
        refuse(id, problem);
      }
    };
    let value;
    try {
      value = compute();
    } catch (error) {
      if (error instanceof ProtocolError) throw error;
      return fail(error, false);
    }
    const waits = params.awaitPromise && value !== null && typeof value === "object" && attempt(() => typeof value.then === "function", false);
    if (waits) apply(then, resolve(value), [succeed, (error) => fail(error, true)]);
    else succeed(value);
  }
  const argument = (given, context) => {
    if (given.objectId !== undefined) {
      const object = find(given.objectId);
      if (object.context.frame !== context.frame) throw new ProtocolError("Argument should belong to the same JavaScript world as target object");
      return object.value;
    }
    const special = given.unserializableValue;
    if (special === undefined) return given.value;
    return special.endsWith("n") ? BigInt(special.slice(0, -1)) : Number(special);
  };

  // Functions of the page that report to the tools. `addBinding` in several
  // worlds shares one function; the last world is told.
  const bindings = new Map();
  function bind(name, context) {
    const targets = context ? [context.frame] : [main, ...frames.values()];
    for (const frame of targets) {
      const key = `${frame.id} ${name}`;
      const known = bindings.get(key);
      if (known) {
        if (context) known.context = context;
        continue;
      }
      const binding = { context: context ?? frame.contexts[0] };
      bindings.set(key, binding);
      const call = (payload) => {
        if (typeof payload !== "string") throw new TypeError("Invalid arguments: should be exactly one string.");
        event("Runtime.bindingCalled", { name, payload, executionContextId: binding.context.id });
      };
      if (frame === main) defineProperty(window, name, { value: call, writable: true, configurable: true, enumerable: true });
      else frame.state.window[name] = call;
    }
  }

  // --------------------------------------------------------------- nodes
  function nodeOf(params) {
    if (params.objectId !== undefined) {
      const { value } = find(params.objectId);
      if (!(value instanceof Node)) throw new ProtocolError("Object id doesn't reference a Node");
      return value;
    }
    const id = params.backendNodeId ?? params.nodeId;
    const node = id === undefined ? null : F.kind(id) ? wrap(id) : null;
    if (!node) throw new ProtocolError(id === undefined ? "Either nodeId, backendNodeId or objectId must be specified" : "Could not find node with given id");
    return node;
  }
  const NAMES = { 3: "#text", 8: "#comment", 9: "#document", 11: "#document-fragment" };
  function nodeInfo(node, depth, budget = { left: 100_000 }) {
    const kind = node.nodeType;
    const kids = kind === 3 || kind === 8 ? [] : F.children(node.__h);
    const info = {
      nodeId: node.__h,
      backendNodeId: node.__h,
      nodeType: kind,
      nodeName: NAMES[kind] ?? node.nodeName,
      localName: kind === 1 ? node.localName : "",
      nodeValue: node.nodeValue ?? "",
      childNodeCount: kids.length,
    };
    const parent = F.parent(node.__h);
    if (parent) info.parentId = parent;
    if (kind === 1) {
      info.attributes = node.getAttributeNames().flatMap((name) => [name, node.getAttribute(name) ?? ""]);
      const frame = frames.get(node) ?? (node.localName === "html" ? frameOfDocument(node.parentNode) : null);
      if (frame) info.frameId = frame.id;
      if (frame && frame !== main && frame.el === node) info.contentDocument = nodeInfo(documentOf(frame), 0, budget);
      const root = F.shadowRoot(node.__h);
      if (root) info.shadowRoots = [{ ...nodeInfo(wrap(root), depth === 0 ? 0 : depth - 1, budget), shadowRootType: "open" }];
    } else if (kind === 9) {
      const frame = frameOfDocument(node);
      info.documentURL = info.baseURL = frame ? urlOf(frame) : "about:blank";
      info.xmlVersion = "";
    }
    if (depth !== 0 && kids.length) {
      info.children = [];
      for (const kid of kids) {
        if (budget.left-- <= 0) break;
        info.children.push(nodeInfo(wrap(kid), depth - 1, budget));
      }
    }
    return info;
  }
  const quad = (x, y, width, height) => [x, y, x + width, y, x + width, y + height, x, y + height];
  const elementOf = (node) => (node.nodeType === 1 ? node : node.parentElement);
  function boxOf(node) {
    const g = F.geometry(elementOf(node)?.__h ?? 0);
    if (!g) throw new ProtocolError(node.isConnected ? "Node does not have a layout object" : "Node is detached from document");
    return g;
  }
  function scrollToNode(node) {
    const el = elementOf(node);
    if (!el?.isConnected) throw new ProtocolError("Node is detached from document");
    boxOf(el);
    const seen = () => {
      const { top, bottom, left, right } = el.getBoundingClientRect();
      return top >= 0 && left >= 0 && bottom <= window.innerHeight && right <= window.innerWidth;
    };
    // Also shows what a box that scrolls hides.
    for (let up = el.parentElement; up && up !== document.body; up = up.parentElement) {
      const g = F.geometry(up.__h);
      if (!g || g[15] <= g[11] + 1 || !/auto|scroll|hidden/.test(F.computed(up.__h, "overflow-y") ?? "")) continue;
      const r = el.getBoundingClientRect();
      if (r.top < g[1] || r.bottom > g[1] + g[3]) return el.scrollIntoView({ block: "center" });
    }
    if (!seen()) el.scrollIntoView({ block: "center" });
  }

  // --------------------------------------------------- accessible names
  const ROLES = { article: "article", aside: "complementary", button: "button", dialog: "dialog", footer: "contentinfo", form: "form", h1: "heading", h2: "heading", h3: "heading", h4: "heading", h5: "heading", h6: "heading", header: "banner", hr: "separator", img: "image", li: "listitem", main: "main", nav: "navigation", ol: "list", option: "option", p: "paragraph", progress: "progressbar", section: "region", select: "combobox", table: "table", td: "cell", textarea: "textbox", th: "columnheader", tr: "row", ul: "list", iframe: "Iframe", summary: "DisclosureTriangle" };
  const INPUT_ROLES = { button: "button", checkbox: "checkbox", image: "button", number: "spinbutton", radio: "radio", range: "slider", reset: "button", search: "searchbox", submit: "button" };
  function roleOf(el) {
    const given = el.getAttribute("role")?.trim().split(/\s+/)[0];
    if (given) return given === "img" ? "image" : given;
    if (el.localName === "a") return el.hasAttribute("href") ? "link" : "generic";
    if (el.localName === "input") return el.type === "hidden" ? "none" : (INPUT_ROLES[el.type] ?? "textbox");
    if (el.localName === "select" && el.multiple) return "listbox";
    return ROLES[el.localName] ?? "generic";
  }
  const words = (text) => text.replace(/\s+/g, " ").trim();
  function nameOf(el) {
    const by = el.getAttribute("aria-labelledby");
    if (by) return words(by.split(/\s+/).map((id) => document.getElementById(id)?.textContent ?? "").join(" "));
    const given = el.getAttribute("aria-label");
    if (given?.trim()) return words(given);
    const role = roleOf(el);
    if (el.localName === "img") return words(el.getAttribute("alt") ?? el.getAttribute("title") ?? "");
    if (el.localName === "input" && role === "button") return words(el.value || (el.type === "submit" ? "Submit" : el.type === "reset" ? "Reset" : ""));
    const labels = el.labels;
    if (labels?.length) return words([...labels].map((label) => label.textContent).join(" "));
    if (/^(button|link|heading|option|cell|columnheader|row|tab|menuitem|menuitemcheckbox|menuitemradio|checkbox|radio|switch|treeitem|tooltip|DisclosureTriangle)$/.test(role) && el.localName !== "input") {
      const text = words(el.textContent) || [...el.querySelectorAll("img[alt]")].map((img) => img.alt).join(" ");
      if (text) return text;
    }
    return words(el.getAttribute("title") ?? el.getAttribute("placeholder") ?? "");
  }
  const accessible = (el) => ({ nodeId: String(el.__h), ignored: false, role: { type: "role", value: roleOf(el) }, name: { type: "computedString", value: nameOf(el) }, properties: [], childIds: [], backendDOMNodeId: el.__h });

  // --------------------------------------------------- text & selection
  const TEXT_TYPES = /^(text|search|url|tel|email|password|number|date|datetime-local|month|time|week|color)$/;
  const isField = (el) => el?.localName === "textarea" || (el?.localName === "input" && TEXT_TYPES.test(el.type));
  const selections = new WeakMap();
  function selectionOf(el) {
    const known = selections.get(el);
    const { length } = el.value;
    if (known && known.value === el.value) return known;
    return { start: length, end: length, direction: "none", value: el.value };
  }
  function select(el, start, end = start, direction = "none") {
    const most = el.value.length;
    const to = Math.min(Math.max(0, end), most);
    selections.set(el, { start: Math.min(Math.max(0, start), to), end: to, direction, value: el.value });
  }
  // Fields a user changed since they last said so with `change`.
  const edited = new Set();
  const settle = (el) => {
    if (edited.delete(el)) el.dispatchEvent(trusted(new Event("change", { bubbles: true })));
  };
  function trusted(e) {
    e.isTrusted = true;
    return e;
  }
  const typing = (type, inputType, data) => trusted(new InputEvent(type, { bubbles: true, composed: true, cancelable: type === "beforeinput", inputType, data }));
  // Puts text in place of what is selected in a field.
  function replaceSelection(el, text, inputType, { start, end } = selectionOf(el)) {
    if (el.readOnly || I.automation().isDisabled(el)) return;
    if (start === end && !text) return;
    if (!el.dispatchEvent(typing("beforeinput", inputType, text || null))) return;
    const old = el.value;
    const limit = parseInt(el.getAttribute("maxlength") ?? "", 10);
    if (limit >= 0) text = text.slice(0, Math.max(0, limit - (old.length - (end - start))));
    I.automation().setValue(el, old.slice(0, start) + text + old.slice(end));
    select(el, start + text.length);
    edited.add(el);
    el.dispatchEvent(typing("input", inputType, text || null));
  }
  const host = (el) => {
    for (let n = el; n?.getAttribute; n = n.parentElement) if (I.automation().editable(n)) return n;
    return null;
  };
  const ranges = [];
  // The part of the page's selection inside `el`.
  const rangeIn = (el) => ranges.find((r) => el.contains(r.startContainer));
  function clearRange(range) {
    const { startContainer: a, startOffset: i, endContainer: b, endOffset: j } = range;
    if (a === b) {
      if (a.nodeType === 3) a.data = a.data.slice(0, i) + a.data.slice(j);
      else for (const node of [...a.childNodes].slice(i, j)) node.remove();
    } else {
      // What is between the two ends, then the ends themselves.
      const root = range.commonAncestorContainer;
      for (const node of [...root.querySelectorAll("*"), ...textsIn(root)]) {
        const after = a.compareDocumentPosition(node) & 4;
        const before = b.compareDocumentPosition(node) & 2;
        if (after && before && !node.contains(b) && !node.contains(a)) node.remove();
      }
      if (a.nodeType === 3) a.data = a.data.slice(0, i);
      if (b.nodeType === 3) b.data = b.data.slice(j);
    }
    range.setStart(a, i);
    range.setEnd(a, i);
  }
  const textsIn = (root) => {
    const texts = [];
    const walk = document.createTreeWalker(root, 4);
    while (walk.nextNode()) texts.push(walk.currentNode);
    return texts;
  };
  function typeRich(el, text, inputType) {
    let range = rangeIn(el);
    if (!range) {
      range = document.createRange();
      const last = textsIn(el).at(-1);
      if (last) range.setStart(last, last.data.length), range.setEnd(last, last.data.length);
      else range.setStart(el, el.childNodes.length), range.setEnd(el, el.childNodes.length);
      ranges.splice(0, ranges.length, range);
    }
    if (!el.dispatchEvent(typing("beforeinput", inputType, text || null))) return;
    const { startContainer: at, startOffset: i } = range;
    if (!range.collapsed) clearRange(range);
    else if (inputType === "deleteContentBackward" && at.nodeType === 3 && i > 0) {
      at.data = at.data.slice(0, i - 1) + at.data.slice(i);
      range.setStart(at, i - 1), range.setEnd(at, i - 1);
    } else if (inputType === "deleteContentForward" && at.nodeType === 3) at.data = at.data.slice(0, i) + at.data.slice(i + 1);
    if (text) {
      const { startContainer: node, startOffset: offset } = range;
      if (text === "\n") {
        const br = document.createElement("br");
        if (node.nodeType === 3) {
          const rest = document.createTextNode(node.data.slice(offset));
          node.data = node.data.slice(0, offset);
          node.parentNode.insertBefore(rest, node.nextSibling);
          node.parentNode.insertBefore(br, rest);
          range.setStart(rest, 0), range.setEnd(rest, 0);
        } else {
          node.insertBefore(br, node.childNodes[offset] ?? null);
          range.setStart(node, offset + 1), range.setEnd(node, offset + 1);
        }
      } else if (node.nodeType === 3) {
        node.data = node.data.slice(0, offset) + text + node.data.slice(offset);
        range.setStart(node, offset + text.length), range.setEnd(node, offset + text.length);
      } else {
        const made = document.createTextNode(text);
        node.insertBefore(made, node.childNodes[offset] ?? null);
        range.setStart(made, text.length), range.setEnd(made, text.length);
      }
    }
    el.dispatchEvent(typing("input", inputType, text || null));
  }
  function insertText(text, inputType = "insertText") {
    const el = I.activeElement();
    if (isField(el)) replaceSelection(el, el.localName === "input" ? text.replace(/[\r\n]+/g, " ") : text, inputType);
    else if (el && host(el)) typeRich(host(el), text, inputType);
  }
  const selection = {
    get rangeCount() { return ranges.length; },
    get anchorNode() { return ranges[0]?.startContainer ?? null; },
    get anchorOffset() { return ranges[0]?.startOffset ?? 0; },
    get focusNode() { return ranges[0]?.endContainer ?? null; },
    get focusOffset() { return ranges[0]?.endOffset ?? 0; },
    get isCollapsed() { return !ranges.length || ranges[0].collapsed; },
    get type() { return !ranges.length ? "None" : ranges[0].collapsed ? "Caret" : "Range"; },
    getRangeAt: (i) => ranges[i],
    addRange(range) { if (!ranges.length) ranges.push(range); },
    removeRange(range) { if (ranges[0] === range) ranges.length = 0; },
    removeAllRanges() { ranges.length = 0; },
    empty() { ranges.length = 0; },
    collapse(node, offset = 0) { this.setBaseAndExtent(node, offset, node, offset); },
    setPosition(node, offset) { this.collapse(node, offset); },
    collapseToStart() { ranges[0]?.collapse(true); },
    collapseToEnd() { ranges[0]?.collapse(false); },
    selectAllChildren(node) { this.setBaseAndExtent(node, 0, node, node.childNodes.length); },
    setBaseAndExtent(a, i, b, j) {
      const range = document.createRange();
      range.setStart(a, i);
      range.setEnd(b, j);
      ranges.splice(0, ranges.length, range);
    },
    extend(node, offset = 0) { ranges[0]?.setEnd(node, offset); },
    containsNode: (node) => !!ranges[0]?.commonAncestorContainer.contains(node),
    deleteFromDocument() { if (ranges[0]) clearRange(ranges[0]); },
    modify() {},
    toString() {
      const el = I.activeElement();
      if (isField(el)) {
        const { start, end } = selectionOf(el);
        return el.value.slice(start, end);
      }
      return ranges[0]?.toString() ?? "";
    },
  };

  // --------------------------------------------------------------- input
  const modifiers = (bits = 0) => ({ altKey: !!(bits & 1), ctrlKey: !!(bits & 2), metaKey: !!(bits & 4), shiftKey: !!(bits & 8) });
  const BUTTONS = { none: 0, left: 1, right: 2, middle: 4, back: 8, forward: 16 };
  const NUMBERS = { left: 0, middle: 1, right: 2, back: 3, forward: 4 };
  const mouse = { over: null, down: null, buttons: 0 };
  function chain(el) {
    const path = [];
    for (let n = el; n; n = n.parentElement) path.push(n);
    return path;
  }
  function pointing(p) {
    const init = { bubbles: true, composed: true, cancelable: true, view: window, clientX: p.x, clientY: p.y, screenX: p.x, screenY: p.y, buttons: mouse.buttons, ...modifiers(p.modifiers) };
    return (C, type, more = {}) => {
      const e = trusted(new C(type, { ...init, pointerId: 1, pointerType: p.pointerType ?? "mouse", isPrimary: true, pressure: mouse.buttons ? 0.5 : 0, ...more }));
      e.pageX = p.x + window.scrollX;
      e.pageY = p.y + window.scrollY;
      e.offsetX = e.offsetY = 0;
      e.movementX = e.movementY = 0;
      return e;
    };
  }
  const targetAt = (p) => wrap(F.elementAt(p.x, p.y)) ?? document.documentElement;
  const isOff = (el) => {
    const control = el.closest?.("button, input, select, textarea");
    return !!control && I.automation().isDisabled(control);
  };
  function moveTo(el, make) {
    const from = mouse.over?.isConnected ? mouse.over : null;
    mouse.over = el;
    if (from !== el) {
      const [old, now] = [chain(from), chain(el)];
      const still = { bubbles: false, cancelable: false };
      if (from && !isOff(from)) {
        from.dispatchEvent(make(PointerEvent, "pointerout", { relatedTarget: el }));
        from.dispatchEvent(make(MouseEvent, "mouseout", { relatedTarget: el }));
      }
      for (const n of old) {
        if (now.includes(n)) break;
        n.dispatchEvent(make(PointerEvent, "pointerleave", { ...still, relatedTarget: el }));
        n.dispatchEvent(make(MouseEvent, "mouseleave", { ...still, relatedTarget: el }));
      }
      if (!isOff(el)) {
        el.dispatchEvent(make(PointerEvent, "pointerover", { relatedTarget: from }));
        el.dispatchEvent(make(MouseEvent, "mouseover", { relatedTarget: from }));
      }
      for (const n of now.filter((n) => !old.includes(n)).reverse()) {
        n.dispatchEvent(make(PointerEvent, "pointerenter", { ...still, relatedTarget: from }));
        n.dispatchEvent(make(MouseEvent, "mouseenter", { ...still, relatedTarget: from }));
      }
    }
  }
  function* click(el, make, count) {
    const { activating } = I.automation();
    yield* activating(el, make(PointerEvent, "click", { button: 0, detail: count }));
    if (count === 2) el.dispatchEvent(make(MouseEvent, "dblclick", { detail: 2 }));
  }
  function* mouseInput(p) {
    const button = p.button ?? "none";
    const count = p.clickCount ?? 0;
    if (p.type === "mouseWheel") {
      const el = targetAt(p);
      const { WheelEvent } = window;
      const e = Object.assign(pointing(p)(WheelEvent, "wheel"), { deltaX: p.deltaX ?? 0, deltaY: p.deltaY ?? 0, deltaZ: 0, deltaMode: 0 });
      if (el.dispatchEvent(e)) scrollFrom(el, e.deltaX, e.deltaY);
      return;
    }
    if (p.type === "mousePressed") mouse.buttons |= BUTTONS[button] ?? 0;
    if (p.type === "mouseReleased") mouse.buttons &= ~(BUTTONS[button] ?? 0);
    const make = pointing(p);
    const el = targetAt(p);
    if (mouse.over !== el || p.type === "mouseMoved") moveTo(el, make);
    const off = isOff(el);
    if (p.type === "mouseMoved") {
      if (off) return;
      el.dispatchEvent(make(PointerEvent, "pointermove", { button: -1 }));
      el.dispatchEvent(make(MouseEvent, "mousemove"));
      return;
    }
    const which = { button: NUMBERS[button] ?? 0, detail: count };
    if (p.type === "mousePressed") {
      mouse.down = off ? null : el;
      if (off) return;
      el.dispatchEvent(make(PointerEvent, "pointerdown", which));
      const go = el.dispatchEvent(make(MouseEvent, "mousedown", which));
      yield;
      if (go) {
        const label = el.closest?.("label");
        // Its control gets the focus with the click.
        if (!label || el.closest("button, input, select, textarea, a, [tabindex]")) I.automation().focusByMouse(el);
        const field = I.activeElement();
        if (field === el && isField(el) && button === "left") {
          const { value } = el;
          if (count >= 3 || (count === 2 && !/\s/.test(value))) select(el, 0, value.length);
          else if (count === 2) select(el, value.search(/\S+\s*$/), value.trimEnd().length);
          else select(el, value.length);
        } else if (count >= 3 && host(el)) selection.selectAllChildren(el);
        else if (count === 1) selection.removeAllRanges();
      }
      if (button === "right") el.dispatchEvent(make(PointerEvent, "contextmenu", which));
      return;
    }
    if (p.type !== "mouseReleased") throw new ProtocolError(`Unexpected event type '${p.type}'`, -32602);
    const { down } = mouse;
    mouse.down = null;
    if (!off) {
      el.dispatchEvent(make(PointerEvent, "pointerup", which));
      el.dispatchEvent(make(MouseEvent, "mouseup", which));
      yield;
    }
    // A click belongs to whatever holds both ends of the press.
    const common = down?.isConnected ? chain(down).find((n) => n.contains(el)) : null;
    if (!common || off || !count) return;
    if (button === "left") yield* click(common, make, count);
    else common.dispatchEvent(make(PointerEvent, "auxclick", which));
  }
  function scrollFrom(el, dx, dy) {
    for (let up = el; up && up !== document.body && up !== document.documentElement; up = up.parentElement) {
      const g = F.geometry(up.__h);
      if (!g) continue;
      const room = (axis, size, inner, at, by) => g[size] > g[inner] + 1 && /auto|scroll/.test(F.computed(up.__h, `overflow-${axis}`) ?? "") && (by < 0 ? g[at] > 0 : g[at] + g[inner] < g[size] - 1);
      if ((dy && room("y", 15, 11, 13, dy)) || (dx && room("x", 14, 10, 12, dx))) return up.scrollBy(dx, dy);
    }
    window.scrollBy(dx, dy);
  }
  let touched = null;
  function* touchInput(p) {
    const points = p.touchPoints ?? [];
    const first = points[0] ?? touched?.point;
    const at = { x: first?.x ?? 0, y: first?.y ?? 0, modifiers: p.modifiers, pointerType: "touch" };
    const make = pointing(at);
    if (p.type === "touchStart") touched = { el: targetAt(at), point: at, moved: false };
    if (!touched) return;
    const { el } = touched;
    const list = points.map((point, i) => ({ identifier: point.id ?? i, target: el, clientX: point.x, clientY: point.y, pageX: point.x + window.scrollX, pageY: point.y + window.scrollY, screenX: point.x, screenY: point.y, radiusX: 1, radiusY: 1, force: 1 }));
    const name = { touchStart: "touchstart", touchMove: "touchmove", touchEnd: "touchend", touchCancel: "touchcancel" }[p.type];
    if (!name) throw new ProtocolError(`Unexpected event type '${p.type}'`, -32602);
    const e = Object.assign(make(UIEvent, name), { touches: list, targetTouches: list, changedTouches: list });
    el.dispatchEvent(make(PointerEvent, { touchstart: "pointerdown", touchmove: "pointermove", touchend: "pointerup", touchcancel: "pointercancel" }[name]));
    const go = el.dispatchEvent(e);
    yield;
    if (p.type === "touchMove") touched.moved = true;
    if (p.type !== "touchEnd" && p.type !== "touchCancel") return;
    const { moved } = touched;
    touched = null;
    // A tap also counts as a click.
    if (p.type === "touchEnd" && go && !moved && el.isConnected && !isOff(el)) {
      for (const type of ["mousemove", "mousedown", "mouseup"]) el.dispatchEvent(make(MouseEvent, type, { detail: 1 }));
      I.automation().focusByMouse(el);
      yield* click(el, make, 1);
    }
  }

  let clipboard = "";
  let armed = null;
  const pushable = (el) => el.localName === "button" || el.localName === "summary" || (el.localName === "input" && /^(button|submit|reset|image|checkbox|radio|color|file)$/.test(el.type));
  function nextFocus(from, back) {
    const all = F.query(document.__h, "a[href],area[href],button,input,select,textarea,summary,iframe,[tabindex],[contenteditable]", false)
      .map(wrap)
      .filter((el) => I.isFocusable(el) && el.getAttribute("tabindex") !== "-1" && el.type !== "hidden" && F.geometry(el.__h));
    const order = (el) => (Number(el.getAttribute("tabindex")) > 0 ? Number(el.getAttribute("tabindex")) : Infinity);
    all.sort((a, b) => (order(a) === order(b) ? 0 : order(a) - order(b)));
    if (!all.length) return null;
    const at = all.indexOf(from);
    return at < 0 ? all[back ? all.length - 1 : 0] : (all[at + (back ? -1 : 1)] ?? null);
  }
  function caret(el, key, extend, far) {
    const { start, end, direction } = selectionOf(el);
    const { length } = el.value;
    // The end of the selection that moves.
    const back = direction === "backward";
    const [fixed, moving] = back ? [end, start] : [start, end];
    const line = (at) => el.value.lastIndexOf("\n", at - 1) + 1;
    const lineEnd = (at) => (el.value.indexOf("\n", at) < 0 ? length : el.value.indexOf("\n", at));
    let to = moving;
    if (key === "Home") to = far ? 0 : line(moving);
    else if (key === "End") to = far ? length : lineEnd(moving);
    else if (key === "ArrowLeft") to = far ? el.value.slice(0, moving).search(/\S+\s*$/) : start !== end && !extend ? start : moving - 1;
    else if (key === "ArrowRight") to = far ? moving + (/^\s*\S+/.exec(el.value.slice(moving))?.[0].length ?? 0) : start !== end && !extend ? end : moving + 1;
    else if (key === "ArrowUp") to = line(moving) === 0 ? 0 : Math.min(line(line(moving) - 1) + moving - line(moving), line(moving) - 1);
    else if (key === "ArrowDown") to = lineEnd(moving) === length ? length : Math.min(lineEnd(moving) + 1 + moving - line(moving), lineEnd(lineEnd(moving) + 1));
    to = Math.min(Math.max(0, to), length);
    if (!extend) select(el, to);
    else if (to < fixed) select(el, to, fixed, "backward");
    else select(el, fixed, to, "forward");
  }
  function selectAll(el) {
    if (isField(el)) select(el, 0, el.value.length);
    else selection.selectAllChildren(host(el) ?? document.body);
  }
  function* editByKey(el, p) {
    const { key } = p;
    const { ctrlKey, metaKey, altKey, shiftKey } = modifiers(p.modifiers);
    const command = ctrlKey || metaKey;
    const field = isField(el);
    const rich = !field && host(el);
    const letter = key.toLowerCase();
    if (p.commands?.includes("selectAll") || (command && letter === "a")) return selectAll(el);
    if (command && /^[cxv]$/.test(letter)) {
      const name = { c: "copy", x: "cut", v: "paste" }[letter];
      const e = trusted(new Event(name, { bubbles: true, composed: true, cancelable: true }));
      e.clipboardData = { types: ["text/plain"], getData: () => clipboard, setData: (_, text) => (clipboard = String(text)) };
      if (!el.dispatchEvent(e)) return;
      if (letter === "v") return insertText(clipboard, "insertFromPaste");
      clipboard = selection.toString() || clipboard;
      if (letter === "x" && field) replaceSelection(el, "", "deleteByCut");
      return;
    }
    const word = altKey || command;
    if (key === "Backspace" || key === "Delete") {
      const back = key === "Backspace";
      const type = back ? "deleteContentBackward" : "deleteContentForward";
      if (rich) return typeRich(rich, "", type);
      if (!field) return;
      let { start, end } = selectionOf(el);
      if (start === end && back) start = word ? Math.max(0, el.value.slice(0, start).search(/\S+\s*$/)) : Math.max(0, start - 1);
      else if (start === end) end = word ? end + (/^\s*\S+/.exec(el.value.slice(end))?.[0].length ?? 0) : Math.min(el.value.length, end + 1);
      return replaceSelection(el, "", type, { start, end });
    }
    if (key === "Tab") {
      const next = nextFocus(el, shiftKey);
      if (!next) return el.blur?.();
      next.focus();
      if (isField(next)) select(next, 0, next.value.length);
      return;
    }
    if (key === "Escape") {
      if (I.needsElements()) chunk("elements").escape();
      return;
    }
    if (field && el.type === "number" && /^Arrow(Up|Down)$/.test(key)) {
      const step = Number(el.getAttribute("step")) || 1;
      const value = String((Number(el.value) || 0) + (key === "ArrowUp" ? step : -step));
      return replaceSelection(el, value, "insertText", { start: 0, end: el.value.length });
    }
    if (/^(Arrow|Home$|End$)/.test(key)) {
      if (field) return caret(el, key, shiftKey, word);
      if (el.localName === "select" && !el.multiple) return stepOption(el, key);
      if (el.localName === "input" && el.type === "radio") return yield* stepRadio(el, /Down|Right/.test(key));
      if (!rich) scrollByKey(el, key, 40);
      return;
    }
    if (/^Page(Up|Down)$/.test(key)) return scrollByKey(el, key, window.innerHeight * 0.875);
    if (key === "Enter") {
      if (el.localName === "textarea") return replaceSelection(el, "\n", "insertLineBreak");
      if (rich) return typeRich(rich, "\n", "insertParagraph");
      if (el.localName === "a" || el.localName === "summary" || (pushable(el) && !/^(checkbox|radio)$/.test(el.type))) return yield* click(el, pointing({ x: 0, y: 0 }), 0);
      if (el.localName === "input") {
        settle(el);
        yield* I.automation().implicitSubmit(el);
      }
      return;
    }
    if (key === " " && pushable(el)) {
      armed = el;
      return;
    }
    if (p.text && !command) insertText(p.text);
  }
  function scrollByKey(el, key, by) {
    if (key === "Home" || key === "End") return window.scrollTo(0, key === "Home" ? 0 : document.documentElement.scrollHeight);
    const [dx, dy] = [/Left/.test(key) ? -by : /Right/.test(key) ? by : 0, /Up/.test(key) ? -by : /Down/.test(key) ? by : 0];
    scrollFrom(el, dx, dy);
  }
  function stepOption(el, key) {
    const open = [...el.options].filter((o) => !o.disabled && !o.hasAttribute("disabled"));
    const at = open.indexOf(el.options[el.selectedIndex]);
    const to = key === "Home" ? 0 : key === "End" ? open.length - 1 : at + (/Down|Right/.test(key) ? 1 : -1);
    if (!open[to] || to === at) return;
    el.selectedIndex = [...el.options].indexOf(open[to]);
    for (const type of ["input", "change"]) el.dispatchEvent(trusted(new Event(type, { bubbles: true })));
  }
  function* stepRadio(el, forward) {
    const name = el.getAttribute("name");
    const all = F.query(document.__h, "input[type=radio]", false).map(wrap).filter((r) => r.getAttribute("name") === name && r.form === el.form && !isOff(r));
    const next = all[(all.indexOf(el) + (forward ? 1 : -1) + all.length) % all.length];
    if (!next || next === el) return;
    next.focus();
    yield* click(next, pointing({ x: 0, y: 0 }), 0);
  }
  function* keyInput(p) {
    const focused = () => I.activeElement() ?? document.body ?? document.documentElement;
    const el = focused();
    if (!el) return;
    const init = { key: p.key ?? "", code: p.code ?? "", keyCode: p.windowsVirtualKeyCode || undefined, repeat: p.autoRepeat, view: window, bubbles: true, composed: true, cancelable: true, ...modifiers(p.modifiers) };
    const make = (type, more) => Object.assign(trusted(new KeyboardEvent(type, { ...init, ...more })), { location: p.location ?? 0 });
    if (p.type === "keyUp") {
      const go = el.dispatchEvent(make("keyup"));
      yield;
      const push = armed === el && p.key === " ";
      armed = null;
      if (push && go) yield* click(el, pointing({ x: 0, y: 0 }), 0);
      return;
    }
    if (p.type === "char") {
      if (p.text) insertText(p.text);
      return;
    }
    if (p.type !== "keyDown" && p.type !== "rawKeyDown") throw new ProtocolError(`Unexpected event type '${p.type}'`, -32602);
    if (!el.dispatchEvent(make("keydown"))) return;
    yield;
    const now = focused();
    if (p.text && !(p.modifiers & 6)) {
      const press = make("keypress", { keyCode: p.text.charCodeAt(0) });
      press.charCode = press.which = p.text.charCodeAt(0);
      if (!now.dispatchEvent(press)) return;
      yield;
    }
    yield* editByKey(now, { ...p, key: p.key ?? p.text ?? "" });
  }

  // --------------------------------------------------- the whole document
  // Set while `document.open` waits for `document.close`.
  let written = null;
  let fresh = false;
  let reopened = false;
  function rewrite(html) {
    lifecycle(main, "init");
    I.activeElement()?.blur();
    ranges.length = 0;
    window.scrollTo(0, 0);
    const next = I.detachedDocument(html);
    document.replaceChildren(...[...next.childNodes].filter((n) => n.nodeType === 1 || n.nodeType === 8));
    F.queueScripts();
    reopened = true;
  }

  // ------------------------------------------------------------- history
  // Steps within this document, by number. The page's owner keeps the list.
  const states = new Map([[0, null]]);
  let step = 0;
  let shown = "";
  let heardHash = false;
  function moved(kind) {
    shown = location.href;
    event("Page.navigatedWithinDocument", { frameId: main.id, url: shown, navigationType: kind });
  }
  function within() {
    if (location.href === shown || stripHash(location.href) !== stripHash(shown)) return;
    const oldURL = shown;
    states.set(++step, null);
    note("history", { push: true, url: location.href, step });
    moved("fragment");
    if (!heardHash) window.dispatchEvent(Object.assign(new Event("hashchange"), { oldURL, newURL: location.href }));
    heardHash = false;
  }

  // -------------------------------------------------------------- frames
  // What intersects changes with every scroll here, unlike in pages that
  // nobody looks at.
  const observers = new Set();
  let observed = 0;
  class IntersectionObserver {
    constructor(callback, options = {}) {
      this._callback = callback;
      this._targets = new Map();
      this.root = options?.root ?? null;
      this.rootMargin = options?.rootMargin ?? "0px";
      this.thresholds = [options?.threshold ?? 0].flat();
    }
    observe(target) {
      if (this._targets.has(target)) return;
      this._targets.set(target, null);
      observers.add(this);
      I.addTimer(() => this._look(), 0, [], false);
    }
    unobserve(target) {
      this._targets.delete(target);
      if (!this._targets.size) observers.delete(this);
    }
    disconnect() {
      this._targets.clear();
      observers.delete(this);
    }
    takeRecords() {
      return [];
    }
    _look() {
      const entries = [];
      const view = this.root?.getBoundingClientRect?.() ?? new window.DOMRect(0, 0, window.innerWidth, window.innerHeight);
      const margins = this.rootMargin.trim().split(/\s+/);
      const side = (i, size) => {
        const text = margins[i] ?? margins[i - 2] ?? margins[0] ?? "0";
        return (parseFloat(text) || 0) * (text.endsWith("%") ? size / 100 : 1);
      };
      const [top, bottom] = [view.top - side(0, view.height), view.bottom + side(2, view.height)];
      const [left, right] = [view.left - side(3, view.width), view.right + side(1, view.width)];
      for (const [target, before] of this._targets) {
        const box = target.getBoundingClientRect();
        const shownBox = !!F.geometry(target.__h);
        const [x, y] = [Math.max(left, box.left), Math.max(top, box.top)];
        const [w, h] = [Math.min(right, box.right) - x, Math.min(bottom, box.bottom) - y];
        const isIntersecting = shownBox && w >= 0 && h >= 0;
        const area = box.width * box.height;
        const ratio = !isIntersecting ? 0 : area ? Math.min(1, (w * h) / area) : 1;
        const passed = this.thresholds.filter((t) => ratio >= t && (t > 0 || isIntersecting)).length;
        const state = `${isIntersecting} ${passed}`;
        if (state === before) continue;
        this._targets.set(target, state);
        entries.push({
          target,
          time: window.performance.now(),
          isIntersecting: isIntersecting && passed > 0,
          intersectionRatio: ratio,
          boundingClientRect: box,
          intersectionRect: isIntersecting ? new window.DOMRect(x, y, w, h) : new window.DOMRect(),
          rootBounds: view,
        });
      }
      if (entries.length) this._callback.call(this, entries, this);
    }
  }

  // ------------------------------------------- what the page sees of it
  const LEVELS = { log: "log", debug: "debug", info: "info", error: "error", warn: "warning", dir: "dir", dirxml: "dirxml", table: "table", trace: "trace", clear: "clear", group: "startGroup", groupCollapsed: "startGroupCollapsed", groupEnd: "endGroup" };
  function say(type, args) {
    const context = main.contexts[0];
    const stackTrace = stackOf(new Error().stack.split("\n").slice(2).join("\n")) ?? { callFrames: [] };
    const described = args.slice(0, 100).map((value) => {
      const object = remote(value, context, { preview: true });
      if (object.objectId) remember(object.objectId);
      return object;
    });
    event("Runtime.consoleAPICalled", { type, args: described, executionContextId: context.id, timestamp: epoch(), stackTrace });
  }
  function replaceConsole() {
    const own = {};
    const quietly = (type, args) => {
      try {
        say(type, args);
      } catch {
        // Too many objects in use. The page must not notice.
      }
    };
    for (const [name, type] of Object.entries(LEVELS)) own[name] = (...args) => quietly(type, args);
    own.assert = (ok, ...args) => ok || quietly("assert", args.length ? args : ["console.assert"]);
    const [counts, times] = [new Map(), new Map()];
    own.count = (label = "default") => {
      counts.set(label, (counts.get(label) ?? 0) + 1);
      quietly("count", [`${label}: ${counts.get(label)}`]);
    };
    own.countReset = (label = "default") => counts.delete(label);
    own.time = (label = "default") => times.set(label, window.performance.now());
    own.timeLog = (label = "default", ...args) => quietly("log", [`${label}: ${window.performance.now() - (times.get(label) ?? 0)} ms`, ...args]);
    own.timeEnd = (label = "default") => {
      quietly("timeEnd", [`${label}: ${window.performance.now() - (times.get(label) ?? 0)} ms`]);
      times.delete(label);
    };
    own.timeStamp = own.profile = own.profileEnd = () => {};
    Object.assign(window.console, own);
  }
  const define = (target, name, get, set) => defineProperty(target, name, { get, set, configurable: true, enumerable: false });
  const method = (target, name, value) => defineProperty(target, name, { value, writable: true, configurable: true, enumerable: false });

  // Names clients of the protocol and forms count on.
  function addMissing() {
    const { HTMLInputElement, HTMLTextAreaElement, HTMLElement, HTMLSelectElement, HTMLButtonElement } = window;
    for (const C of [HTMLInputElement, HTMLTextAreaElement]) {
      const own = C.prototype;
      method(own, "select", function () {
        if (isField(this)) select(this, 0, this.value.length);
      });
      method(own, "setSelectionRange", function (start, end, direction) {
        if (isField(this)) select(this, start ?? 0, end ?? 0, direction);
      });
      method(own, "setRangeText", function (text, start, end) {
        const now = selectionOf(this);
        const [a, b] = [start ?? now.start, end ?? now.end];
        this.value = this.value.slice(0, a) + text + this.value.slice(b);
        select(this, a, a + String(text).length);
      });
      define(own, "selectionStart", function () { return isField(this) ? selectionOf(this).start : null; }, function (v) { select(this, v, Math.max(v, selectionOf(this).end)); });
      define(own, "selectionEnd", function () { return isField(this) ? selectionOf(this).end : null; }, function (v) { select(this, Math.min(v, selectionOf(this).start), v); });
      define(own, "selectionDirection", function () { return isField(this) ? selectionOf(this).direction : null; }, () => {});
    }
    const labels = function () {
      if (this.type === "hidden") return null;
      const { id } = this;
      const all = F.query(this.getRootNode().__h, "label", false).map(wrap);
      return I.nodeList(all.filter((label) => (label.hasAttribute("for") ? !!id && label.getAttribute("for") === id : label.querySelector("input,select,textarea,button") === this)));
    };
    for (const C of [HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLButtonElement]) if (!("labels" in C.prototype)) define(C.prototype, "labels", labels);
    if (!("control" in HTMLElement.prototype)) {
      define(HTMLElement.prototype, "control", function () {
        if (this.localName !== "label") return undefined;
        const id = this.getAttribute("for");
        return id === null ? this.querySelector("input,select,textarea,button") : document.getElementById(id);
      });
    }
    if (!("selectedOptions" in HTMLSelectElement.prototype)) {
      define(HTMLSelectElement.prototype, "selectedOptions", function () {
        const { options, selectedIndex } = this;
        return I.nodeList(this.multiple ? [...options].filter((o) => o.selected) : options[selectedIndex] ? [options[selectedIndex]] : []);
      });
    }
    const option = document.createElement("option").constructor.prototype;
    if (!("label" in option)) {
      define(option, "label", function () {
        return this.getAttribute("label") ?? (this.localName === "option" ? this.text ?? words(this.textContent) : undefined);
      }, function (label) {
        this.setAttribute("label", label);
      });
    }
    if (!("isContentEditable" in HTMLElement.prototype)) define(HTMLElement.prototype, "isContentEditable", function () { return !!host(this); });
    const ownerDocument = getOwnPropertyDescriptor(Node.prototype, "ownerDocument").get;
    define(Node.prototype, "ownerDocument", function () {
      if (frames.size) {
        const root = this.getRootNode({ composed: true });
        if (root !== this && frameOfDocument(root)) return root;
      }
      return ownerDocument.call(this);
    });
    const { ShadowRoot } = chunk("elements");
    for (const name of ["elementFromPoint", "elementsFromPoint"]) {
      if (name in ShadowRoot.prototype) continue;
      method(ShadowRoot.prototype, name, function (x, y) {
        const el = I.within(wrap(F.elementAt(+x, +y)), this);
        return name === "elementFromPoint" ? el : chain(el).filter((n) => n.getRootNode() === this);
      });
    }
    // An element of a shadow tree is its host to the document.
    method(document, "elementFromPoint", (x, y) => I.within(wrap(F.elementAt(+x, +y)), document));
    method(document, "elementsFromPoint", (x, y) => chain(document.elementFromPoint(x, y)));
    method(window, "getSelection", () => selection);
    method(document, "getSelection", () => selection);
    method(window, "IntersectionObserver", IntersectionObserver);
    if (!document.evaluate) {
      method(document, "evaluate", (...args) => chunk("xpath").evaluate(...args));
      defineProperty(window, "XPathResult", { get: () => chunk("xpath").XPathResult, configurable: true, enumerable: false });
    }
    if (!window.visualViewport) {
      const view = new I.EventTarget();
      for (const [name, get] of Object.entries({ width: () => window.innerWidth, height: () => window.innerHeight, pageLeft: () => window.scrollX, pageTop: () => window.scrollY, offsetLeft: () => 0, offsetTop: () => 0, scale: () => 1 })) define(view, name, get);
      method(window, "visualViewport", view);
    }
    addFiles(HTMLInputElement);
  }
  const chosen = new WeakMap();
  const fileList = (files) => Object.assign([...files], { item(i) { return this[i] ?? null; } });
  function addFiles(HTMLInputElement) {
    if (!("files" in HTMLInputElement.prototype)) {
      define(HTMLInputElement.prototype, "files", function () {
        if (this.type !== "file") return null;
        if (!chosen.has(this)) chosen.set(this, fileList([]));
        return chosen.get(this);
      }, function (files) {
        chosen.set(this, fileList(files));
      });
    }
    if (!("DataTransfer" in window)) {
      method(window, "DataTransfer", class DataTransfer {
        constructor() {
          const data = new Map();
          const files = (this.files = fileList([]));
          this.dropEffect = "none";
          this.effectAllowed = "all";
          this.items = { add: (item, type) => (typeof item === "string" ? data.set(type, item) : files.push(item)), clear: () => files.splice(0), get length() { return files.length + data.size; } };
          this.getData = (type) => data.get(type) ?? "";
          this.setData = (type, text) => data.set(type, String(text));
          this.clearData = () => data.clear();
        }
        get types() {
          return this.files.length ? ["Files"] : [];
        }
      });
    }
  }
  function replaceDialogs() {
    const ask = (kind, message, given = "") => {
      const answer = F.ask(kind, stringify({ url: location.href, frameId: main.id, message: String(message ?? ""), type: kind, hasBrowserHandler: false, defaultPrompt: String(given ?? "") }));
      return answer ? parse(answer) : { accept: false };
    };
    method(window, "alert", (message) => void ask("alert", message));
    method(window, "confirm", (message) => ask("confirm", message).accept);
    method(window, "prompt", (message, given) => {
      const { accept, text } = ask("prompt", message, given);
      return accept ? (text ?? "") : null;
    });
    method(window, "open", (url, name = "_blank") => {
      const at = url ? F.resolve(String(url), null) : "about:blank";
      if (/^_(self|top|parent)$/.test(name)) {
        location.href = at;
        return window;
      }
      note("popup", { url: at ?? "about:blank" });
      return { closed: false, opener: window, location: { href: at }, close() { this.closed = true; }, focus() {}, blur() {}, postMessage() {}, addEventListener() {}, removeEventListener() {} };
    });
    method(window, "close", () => note("close"));
  }
  function replaceHistory() {
    const own = window.History.prototype;
    const { pushState } = own;
    const { history } = window;
    history.length = setup.historyLength ?? 1;
    const change = (push) =>
      function (state, title, url) {
        if (url != null && url !== "" && new I.URL(url, location.href).origin !== location.origin) {
          throw new window.DOMException(`Failed to execute '${push ? "push" : "replace"}State' on 'History'`, "SecurityError");
        }
        apply(pushState, this, [state, title, url == null ? url : String(url)]);
        if (push) {
          step++;
          this.length++;
        }
        states.set(step, state);
        note("history", { push, url: location.href, step });
        moved("historyApi");
      };
    method(own, "pushState", change(true));
    method(own, "replaceState", change(false));
    method(own, "back", () => note("go", { delta: -1 }));
    method(own, "forward", () => note("go", { delta: 1 }));
    method(own, "go", (delta = 0) => note("go", { delta: Number(delta) || 0 }));
    window.addEventListener("hashchange", () => (heardHash = true));
  }
  // `localStorage.name` stands for `localStorage.getItem("name")`.
  const named = (area) =>
    new Proxy(area, {
      get: (target, key) => {
        if (typeof key === "symbol" || key in target) {
          const value = target[key];
          return typeof value === "function" ? value.bind(target) : value;
        }
        return target.getItem(key) ?? undefined;
      },
      set: (target, key, value) => (target.setItem(key, value), true),
      has: (target, key) => key in target || target._m.has(key),
      deleteProperty: (target, key) => (target.removeItem(key), true),
      ownKeys: (target) => [...target._m.keys()],
      getOwnPropertyDescriptor: (target, key) => (target._m.has(key) ? { value: target._m.get(key), writable: true, enumerable: true, configurable: true } : undefined),
    });
  function keepStorage() {
    const areas = new Map([[window.localStorage, "local"], [window.sessionStorage, "session"]]);
    for (const [area, name] of areas) for (const [key, value] of setup.storage?.[name] ?? []) area._m.set(key, value);
    const own = window.Storage.prototype;
    const { setItem, removeItem, clear } = own;
    const size = (area) => {
      let total = 0;
      for (const [key, value] of area._m) total += key.length + value.length;
      return total;
    };
    method(own, "setItem", function (key, value) {
      [key, value] = [String(key), String(value)];
      if (size(this) - (this._m.get(key)?.length ?? 0) + key.length + value.length > MOST_STORED) throw new window.DOMException("The quota has been exceeded.", "QuotaExceededError");
      apply(setItem, this, [key, value]);
      if (areas.has(this)) note("storage", { area: areas.get(this), key, value });
    });
    method(own, "removeItem", function (key) {
      apply(removeItem, this, [key]);
      if (areas.has(this)) note("storage", { area: areas.get(this), key: String(key), value: null });
    });
    method(own, "clear", function () {
      apply(clear, this, []);
      if (areas.has(this)) note("storage", { area: areas.get(this), key: null, value: null });
    });
    method(window, "localStorage", named(window.localStorage));
    method(window, "sessionStorage", named(window.sessionStorage));
  }
  function replaceDocumentWrite() {
    const own = window.Document.prototype;
    const { write } = own;
    method(document, "open", () => {
      if (!document.currentScript) written = "";
      return document;
    });
    method(document, "write", (...html) => {
      if (written === null && (document.readyState !== "complete" || document.currentScript)) return apply(write, document, html);
      written = (written ?? "") + html.join("");
      fresh = true;
    });
    method(document, "writeln", (...html) => document.write(...html, "\n"));
    method(document, "close", () => {
      if (written === null) return;
      const html = written;
      written = null;
      fresh = false;
      rewrite(html);
    });
  }
  // Queries that wait to hear of a change.
  const queries = [];
  function watchMedia() {
    const { matchMedia } = window;
    method(window, "matchMedia", (text) => {
      const query = new I.EventTarget();
      const listeners = query.addEventListener.bind(query);
      query.addEventListener = (...args) => {
        if (!queries.includes(query) && queries.length < 1000) queries.push(query);
        listeners(...args);
      };
      query.addListener = (fn) => query.addEventListener("change", fn);
      query.removeListener = (fn) => query.removeEventListener("change", fn);
      Object.assign(query, { media: String(text), onchange: null, _last: matchMedia(text).matches });
      define(query, "matches", () => matchMedia(text).matches);
      return query;
    });
  }
  function mediaChanged() {
    for (const query of queries) {
      if (query.matches === query._last) continue;
      query._last = query.matches;
      query.dispatchEvent(Object.assign(new Event("change"), { matches: query._last, media: query.media }));
    }
  }
  function applyView({ width, height, scale, mobile, screenWidth, screenHeight, orientation }) {
    const changed = width !== window.innerWidth || height !== window.innerHeight;
    I.setView(width, height, {
      orientation: orientation ?? (width > height ? "landscape" : "portrait"),
      ...(mobile ? { hover: "none", "any-hover": "none", pointer: "coarse", "any-pointer": "coarse" } : { hover: "hover", "any-hover": "hover", pointer: "fine", "any-pointer": "fine" }),
    });
    Object.assign(window, { innerWidth: width, innerHeight: height, outerWidth: width, outerHeight: height, devicePixelRatio: scale });
    Object.assign(window.screen, { width: screenWidth || width, height: screenHeight || height, availWidth: screenWidth || width, availHeight: screenHeight || height });
    F.setViewport(width, height, scale, !!mobile);
    if (changed) window.dispatchEvent(new Event("resize"));
    mediaChanged();
  }
  function applyMedia({ media, features }) {
    const wanted = { all: true, screen: media !== "print", print: media === "print", "prefers-color-scheme": "light", "prefers-reduced-motion": "no-preference", "forced-colors": "none", "prefers-contrast": "no-preference" };
    for (const { name, value } of features ?? []) if (value) wanted[name] = value;
    I.setView(window.innerWidth, window.innerHeight, wanted);
    mediaChanged();
  }
  function applyTouch(on) {
    window.navigator.maxTouchPoints = on ? 5 : 0;
    for (const name of ["ontouchstart", "ontouchmove", "ontouchend", "ontouchcancel"]) {
      if (on) window[name] ??= null;
      else delete window[name];
    }
  }
  function applyAgent({ userAgent, platform, acceptLanguage }) {
    const { navigator } = window;
    if (userAgent) {
      F.setUserAgent(userAgent);
      navigator.userAgent = userAgent;
      navigator.appVersion = userAgent.replace(/^Mozilla\//, "");
    }
    if (platform) navigator.platform = platform;
    if (acceptLanguage) {
      navigator.languages = acceptLanguage.split(",").map((l) => l.split(";")[0].trim()).filter(Boolean);
      navigator.language = navigator.languages[0];
    }
  }

  // ------------------------------------------------------------ commands
  const empty = {};
  const box = (params) => {
    const g = boxOf(nodeOf(params));
    const el = elementOf(nodeOf(params));
    const px = (name) => parseFloat(F.computed(el.__h, name)) || 0;
    const sides = (name, suffix = "") => ["top", "right", "bottom", "left"].map((side) => px(`${name}-${side}${suffix}`));
    const [x, y, width, height] = g;
    const inset = ([a, b, c, d], [left, top, w, h]) => [left + d, top + a, w - b - d, h - a - c];
    const border = [x, y, width, height];
    const padding = inset(sides("border", "-width"), border);
    const content = inset(sides("padding"), padding);
    const margin = inset(sides("margin").map((v) => -v), border);
    return { model: { content: quad(...content), padding: quad(...padding), border: quad(...border), margin: quad(...margin), width: Math.round(width), height: Math.round(height) } };
  };
  const sizeOfPage = () => {
    const g = F.geometry(document.documentElement?.__h ?? 0) ?? [];
    const body = F.geometry(document.body?.__h ?? 0) ?? [];
    return [Math.ceil(Math.max(window.innerWidth, g[14] ?? 0, body[14] ?? 0)), Math.ceil(Math.max(window.innerHeight, g[15] ?? 0, g[3] ?? 0))];
  };
  const matching = (root, params) => {
    const found = [];
    for (const el of [root, ...F.query(root.__h, "*", false).map(wrap)]) {
      if (el.nodeType !== 1 || found.length >= 1000) continue;
      if (params.role !== undefined && roleOf(el) !== params.role) continue;
      if (roleOf(el) === "none" || (params.accessibleName !== undefined && nameOf(el) !== params.accessibleName)) continue;
      if (params.role === undefined && roleOf(el) === "generic") continue;
      if (el.closest("[aria-hidden=true]") || !F.geometry(el.__h)) continue;
      found.push(el);
    }
    return found;
  };
  const commands = {
    "Runtime.contexts": () => ({ contexts: [...contexts.values()].map(contextInfo) }),
    "Runtime.releaseObject": ({ objectId }) => (objects.delete(objectId), empty),
    "Runtime.releaseObjectGroup": ({ objectGroup }) => {
      for (const [id, object] of objects) if (object.group === objectGroup) objects.delete(id);
      return empty;
    },
    "Runtime.getProperties"(params) {
      const { value, context, group } = find(params.objectId);
      const options = { group, preview: params.generatePreview };
      const result = [];
      for (const key of ownKeys(Object(value)).slice(0, MOST_PROPERTIES)) {
        const d = attempt(() => getOwnPropertyDescriptor(value, key), null);
        if (!d || (params.accessorPropertiesOnly && !d.get && !d.set)) continue;
        const property = { name: String(key), configurable: !!d.configurable, enumerable: !!d.enumerable, isOwn: true };
        if (typeof key === "symbol") property.symbol = remote(key, context, options);
        if (d.get || d.set) {
          if (d.get) property.get = remote(d.get, context, options);
          if (d.set) property.set = remote(d.set, context, options);
        } else {
          property.writable = !!d.writable;
          property.value = remote(d.value, context, options);
        }
        result.push(property);
      }
      const internalProperties = [];
      const proto = attempt(() => getPrototypeOf(value), null);
      if (proto) internalProperties.push({ name: "[[Prototype]]", value: remote(proto, context, options) });
      return { result, internalProperties };
    },
    "Runtime.addBinding"(params) {
      if (params.executionContextName !== undefined) {
        const named = [...contexts.values()].filter((c) => c.name === params.executionContextName);
        for (const context of named) bind(params.name, context);
      } else bind(params.name, params.executionContextId === undefined ? undefined : contextFor(params, "executionContextId"));
      return empty;
    },
    "Runtime.getHeapUsage": () => ({ usedSize: 0, totalSize: 0, embedderHeapUsedSize: 0, backingStorageSize: 0 }),

    "Page.getFrameTree": () => ({ frameTree: { frame: frameInfo(main), childFrames: [...frames.values()].filter((f) => f.document).map((frame) => ({ frame: frameInfo(frame) })) } }),
    "Page.createIsolatedWorld"({ frameId, worldName = "" }) {
      const frame = frameFor(frameId);
      const known = frame.contexts.find((c) => !c.isDefault && c.name === worldName);
      const context = known ?? addContext(frame, worldName, false);
      if (worldName && !setup.worlds.includes(worldName)) setup.worlds.push(worldName);
      if (!known) announce(context);
      return { executionContextId: context.id };
    },
    // Frames added from now on get this world, too.
    "Page.addWorld"({ name }) {
      if (!setup.worlds.includes(name)) setup.worlds.push(name);
      return empty;
    },
    "Page.runScripts"({ scripts }) {
      for (const script of scripts) runEarly(script);
      return empty;
    },
    "Page.setDocumentContent"({ frameId, html }) {
      const frame = frameFor(frameId);
      if (frame === main) rewrite(String(html));
      else {
        frame.document.open();
        frame.document.write(String(html));
        frame.document.close();
      }
      return empty;
    },
    "Page.getLayoutMetrics"() {
      const [width, height] = sizeOfPage();
      const view = { pageX: Math.round(window.scrollX), pageY: Math.round(window.scrollY), clientWidth: window.innerWidth, clientHeight: window.innerHeight };
      const visual = { offsetX: 0, offsetY: 0, pageX: window.scrollX, pageY: window.scrollY, clientWidth: window.innerWidth, clientHeight: window.innerHeight, scale: 1, zoom: 1 };
      const contentSize = { x: 0, y: 0, width, height };
      return { layoutViewport: view, visualViewport: visual, contentSize, cssLayoutViewport: view, cssVisualViewport: visual, cssContentSize: contentSize };
    },
    "History.restore"({ url, step: to, delta }) {
      const from = location.href;
      step = to;
      location.href = url;
      I.setDocHref(url);
      const state = states.get(to) ?? null;
      window.history.state = state;
      moved("historyApi");
      window.dispatchEvent(Object.assign(new Event("popstate"), { state, delta }));
      if (url !== from && stripHash(url) === stripHash(from)) window.dispatchEvent(Object.assign(new Event("hashchange"), { oldURL: from, newURL: url }));
      heardHash = false;
      return empty;
    },

    "DOM.getDocument": ({ depth = 2 }) => ({ root: nodeInfo(document, depth) }),
    "DOM.describeNode": (params) => ({ node: nodeInfo(nodeOf(params), params.depth ?? 0) }),
    "DOM.requestNode": (params) => ({ nodeId: nodeOf(params).__h }),
    "DOM.resolveNode"(params) {
      const node = nodeOf(params);
      const frame = frameOfDocument(node.nodeType === 9 ? node : node.ownerDocument) ?? main;
      const context = params.executionContextId === undefined ? frame.contexts[0] : contextFor(params, "executionContextId");
      return { object: remote(node, context, { group: params.objectGroup }) };
    },
    "DOM.querySelector": (params) => ({ nodeId: F.query(nodeOf(params).__h, params.selector, true)[0] ?? 0 }),
    "DOM.querySelectorAll": (params) => ({ nodeIds: F.query(nodeOf(params).__h, params.selector, false) }),
    "DOM.getOuterHTML"(params) {
      const node = nodeOf(params);
      return { outerHTML: node.nodeType === 1 ? node.outerHTML : node.nodeType === 9 ? F.innerHTML(node.__h) : node.textContent };
    },
    "DOM.setOuterHTML": (params) => ((nodeOf(params).outerHTML = params.outerHTML), empty),
    "DOM.getAttributes": (params) => ({ attributes: nodeInfo(nodeOf(params), 0).attributes ?? [] }),
    "DOM.setAttributeValue": (params) => (nodeOf(params).setAttribute(params.name, params.value), empty),
    "DOM.removeAttribute": (params) => (nodeOf(params).removeAttribute(params.name), empty),
    "DOM.removeNode": (params) => (nodeOf(params).remove(), empty),
    "DOM.getFrameOwner"({ frameId }) {
      const { el } = frameFor(frameId);
      if (!el) throw new ProtocolError("Frame with the given id does not belong to the target.");
      return { backendNodeId: el.__h, nodeId: el.__h };
    },
    "DOM.getContentQuads"(params) {
      const g = boxOf(nodeOf(params));
      const quads = [];
      for (let i = 17; i < g.length; i += 4) quads.push(quad(g[i], g[i + 1], g[i + 2], g[i + 3]));
      return { quads: quads.length ? quads : [quad(g[0], g[1], g[2], g[3])] };
    },
    "DOM.getBoxModel": box,
    "DOM.getNodeForLocation"({ x, y }) {
      const el = wrap(F.elementAt(x - window.scrollX, y - window.scrollY));
      if (!el) throw new ProtocolError("No node found at given location");
      return { backendNodeId: el.__h, nodeId: el.__h, frameId: main.id };
    },
    "DOM.scrollIntoViewIfNeeded": (params) => (scrollToNode(nodeOf(params)), empty),
    "DOM.focus"(params) {
      const el = nodeOf(params);
      if (el.nodeType !== 1 || !I.isFocusable(el)) throw new ProtocolError("Element is not focusable");
      el.focus();
      return empty;
    },
    // The page's owner has read the files.
    "DOM.setFiles"(params) {
      const el = nodeOf(params);
      if (el.localName !== "input" || el.type !== "file") throw new ProtocolError("Node is not a file input element");
      const { File } = window;
      const files = params.files.map(({ name, type, data }) => new File([Uint8Array.from(window.atob(data), (c) => c.charCodeAt(0))], name, { type }));
      chosen.set(el, fileList(files));
      for (const type of ["input", "change"]) el.dispatchEvent(trusted(new Event(type, { bubbles: true, composed: type === "input" })));
      return empty;
    },
    "Accessibility.queryAXTree": (params) => ({ nodes: matching(params.nodeId ?? params.backendNodeId ?? params.objectId ? nodeOf(params) : document, params).map(accessible) }),

    "Input.insertText": ({ text }) => (insertText(String(text)), empty),
    "Emulation.apply"({ view, media, touch, agent }) {
      if (view) applyView(view);
      if (media) applyMedia(media);
      if (touch !== undefined) applyTouch(touch);
      if (agent) applyAgent(agent);
      return empty;
    },
    "Performance.getMetrics": () => ({
      metrics: Object.entries({ Timestamp: window.performance.now() / 1000, Documents: 1 + frames.size, Frames: 1 + frames.size, JSEventListeners: 0, Nodes: F.query(document.__h, "*", false).length, LayoutCount: 0, RecalcStyleCount: 0, LayoutDuration: 0, RecalcStyleDuration: 0, ScriptDuration: 0, TaskDuration: 0, JSHeapUsedSize: 0, JSHeapTotalSize: 0 }).map(([name, value]) => ({ name, value })),
    }),
  };
  // Those that run in steps, between which promise jobs run.
  const gradual = {
    "Input.dispatchMouseEvent": mouseInput,
    "Input.dispatchKeyEvent": keyInput,
    "Input.dispatchTouchEvent": touchInput,
  };
  // Those that answer when they are ready.
  const answering = {
    "Runtime.evaluate"(id, params) {
      const context = contextFor(params);
      conclude(id, params, context, () => run(params.expression, context));
    },
    "Runtime.callFunctionOn"(id, params) {
      const target = params.objectId === undefined ? null : find(params.objectId);
      if (!target && params.executionContextId === undefined && params.uniqueContextId === undefined) throw new ProtocolError("Either objectId or executionContextId or uniqueContextId must be specified");
      const context = target?.context ?? contextFor(params, "executionContextId");
      const args = (params.arguments ?? []).map((given) => argument(given, context));
      conclude(id, params, context, () => {
        const fn = run(`(${params.functionDeclaration}\n)`, context);
        if (typeof fn !== "function") throw new ProtocolError("Given expression does not evaluate to a function");
        return apply(fn, target ? target.value : context.frame === main ? window : context.frame.state.window, args);
      });
    },
    "Runtime.awaitPromise"(id, params) {
      const { value, context } = find(params.promiseObjectId);
      if (!(value instanceof Promise)) throw new ProtocolError("Could not find promise with given id");
      conclude(id, { ...params, awaitPromise: true }, context, () => value);
    },
  };
  function dispatch(id, name, json) {
    try {
      const params = parse(json);
      if (gradual[name]) {
        const steps = gradual[name](params);
        return () => {
          try {
            if (!steps.next().done) return true;
            respond(id, empty);
          } catch (error) {
            if (!(error instanceof ProtocolError)) I.reportError(error);
            refuse(id, error);
          }
          return false;
        };
      }
      if (answering[name]) answering[name](id, params);
      else if (commands[name]) respond(id, commands[name](params));
      else refuse(id, new ProtocolError(`'${name}' wasn't found`, -32601));
    } catch (error) {
      refuse(id, error);
    }
    return undefined;
  }

  // ------------------------------------------------------------- running
  function runEarly({ source, worldName }) {
    const context = main.contexts.find((c) => c.name === (worldName ?? "")) ?? main.contexts[0];
    try {
      run(source, context);
    } catch (error) {
      thrown(error, false);
    }
  }
  function begin() {
    I.setNow(F.advanceClock());
    for (const context of main.contexts) announce(context);
    for (const { name, world } of setup.bindings) {
      const context = world === null ? undefined : main.contexts.find((c) => c.name === world);
      if (world === null || context) bind(name, context);
    }
    for (const script of setup.scripts) runEarly(script);
  }
  function fireLoad() {
    globalThis.__headless_chicken_lifecycle();
    // Tools wait for these even if a script of the page threw in between.
    for (const name of ["DOMContentLoaded", "load"]) finished(name);
    unfinished = null;
  }
  let unfinished = null;
  function finished(name) {
    if (!unfinished?.has(name)) return;
    unfinished.delete(name);
    lifecycle(main, name);
  }
  const loadAgain = () => {
    unfinished = new Set(["DOMContentLoaded", "load"]);
    fireLoad();
  };

  const hooks = {
    dispatch,
    begin,
    loaded: () => {
      syncFrames(true);
      loadAgain();
    },
    // Runs one timer that is due.
    tick() {
      I.setNow(F.advanceClock());
      return globalThis.__headless_chicken_runNextTimer(-1) === 1;
    },
    // Looks at what changed. Returns how long until the next timer.
    after(commanded) {
      I.setNow(F.advanceClock());
      if (written !== null && fresh) {
        fresh = false;
        rewrite(written);
      }
      if (reopened && !commanded) {
        reopened = false;
        loadAgain();
      }
      within();
      syncFrames(commanded);
      if (observers.size && I.now() - observed > 100) {
        observed = I.now();
        for (const observer of [...observers]) observer._look();
      }
      let next = reopened ? 0 : -1;
      for (const { due } of I.timers.values()) {
        const left = Math.max(0, due - I.now());
        if (next < 0 || left < next) next = left;
      }
      return observers.size && (next < 0 || next > 100) ? 100 : next;
    },
  };

  function start(json) {
    setup = parse(json);
    lastContext = setup.firstContext;
    main = { id: setup.frameId, loader: setup.loaderId, contexts: [], el: null };
    I.setNow(F.advanceClock());
    shown = location.href;
    addContext(main, "", true);
    for (const name of setup.worlds) addContext(main, name, false);
    I.setOnError((error) => thrown(error, false));
    globalThis.__headless_chicken_flushRejections = () => {
      for (const realm of I.realms) realm.__headless_chicken_flushRejections();
      for (const [promise, reason] of [...I.rejected]) {
        I.rejected.delete(promise);
        const e = Object.assign(new Event("unhandledrejection", { cancelable: true }), { promise, reason });
        if (window.dispatchEvent(e)) thrown(reason, true);
      }
    };
    addMissing();
    replaceConsole();
    replaceDialogs();
    replaceHistory();
    keepStorage();
    replaceDocumentWrite();
    watchMedia();
    if (setup.emulation) commands["Emulation.apply"](setup.emulation);
    if (setup.name) window.name = setup.name;
    // The page's own listeners come after this one.
    document.addEventListener("DOMContentLoaded", () => finished("DOMContentLoaded"));
    window.addEventListener("load", (e) => e.target === window && finished("load"));
    window.addEventListener("blur", (e) => settle(e.target), true);
    window.addEventListener("click", ({ target: el, defaultPrevented }) => {
      if (el.localName === "input" && el.type === "file" && !defaultPrevented) {
        note("chooser", { frameId: main.id, mode: el.hasAttribute("multiple") ? "selectMultiple" : "selectSingle", backendNodeId: el.__h });
      }
    });
    return hooks;
  }

  I.provide("inspector", { start });
});
