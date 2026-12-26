// Web workers. A worker is a second global object with the browser's parts
// that need no page. It shares the page's thread, clock and limits: its
// timers and messages take turns with those of the page.
//
// This chunk runs on both sides: `Worker` in the page, `enter` in the
// worker's own global object.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, URL, Event, EventTarget, chunk, addTimer } = I;
  const { ErrorEvent, MessageEvent } = chunk("webapis");
  const MAX_WORKERS = 8;
  const clone = (v, transfer) => {
    const options = Array.isArray(transfer) ? { transfer } : (transfer ?? {});
    return chunk("data").structuredClone(v, options);
  };
  const portsIn = (transfer) => [...(Array.isArray(transfer) ? transfer : (transfer?.transfer ?? []))].filter((v) => Object.prototype.toString.call(v) === "[object MessagePort]");

  // -------------------------------------------------- the page's side
  // Called with the global objects of new workers, in order.
  const arriving = [];
  const arrived = (realm) => arriving.shift()?.(realm);
  const running = new Set();
  async function launch(plan) {
    const loading = /^blob:/.test(plan.url) ? readBlob(plan.url) : plan.type === "module" ? "" : read(plan.url);
    const [source, realm] = await Promise.all([loading, new Promise((done) => (arriving.push(done), F.makeRealm()))]);
    return { source, realm };
  }
  function readBlob(url) {
    const blob = chunk("data").blobAt(url);
    if (!blob) throw new Error(`${url} was not found`);
    return blob.text();
  }
  async function read(url) {
    const response = await chunk("net").fetch(url);
    if (!response.ok) throw new Error(`${url} answered with ${response.status}`);
    return response.text();
  }
  // What the worker may use of the page.
  const hostFor = (plan, more) => ({
    url: plan.url,
    name: plan.name,
    addTimer(fn, delay, args, repeat) {
      if (plan.ended) return 0;
      const run = (...values) => {
        if (!repeat) plan.timers.delete(id);
        fn(...values);
      };
      const id = addTimer(run, delay, args, repeat);
      plan.timers.add(id);
      return id;
    },
    clearTimer(id) {
      if (plan.timers.delete(id)) I.clearTimer(id);
    },
    now: () => I.now(),
    blobAt: (url) => chunk("data").blobAt(url),
    failed: (error) => plan.tell(error),
    ...more,
  });
  function end(owner, plan) {
    plan.ended = true;
    running.delete(owner);
    for (const id of plan.timers) I.clearTimer(id);
    plan.timers.clear();
    I.realms.delete(plan.realm);
    plan.realm = null;
  }
  const tellOf = (worker) => (error) => {
    const message = error?.message !== undefined ? `Uncaught ${error.name ?? "Error"}: ${error.message}` : String(error);
    if (worker.dispatchEvent(new ErrorEvent("error", { message, error: null, cancelable: true }))) F.console("error", message);
  };
  // Runs the worker's script, then hands it what was sent meanwhile.
  async function run(worker, plan, host, ready) {
    try {
      const { source, realm } = await launch(plan);
      if (plan.ended) return;
      plan.realm = realm;
      I.realms.add(realm);
      const scope = realm.__headless_chicken_enter(hostFor(plan, host));
      if (plan.type === "module" && !source) await scope.module(plan.url);
      else if (plan.type === "module") await scope.module(plan.url, source);
      else scope.run(source, plan.url);
      ready(scope);
    } catch (error) {
      plan.tell(error);
    }
  }

  class Worker extends EventTarget {
    constructor(url, options) {
      super();
      let waiting = [];
      let scope = null;
      let plan = { ended: false };
      const hidden = (name, value) => Object.defineProperty(this, name, { value });
      const deliver = (data, ports) => addTimer(() => plan.ended || scope.receive(data, ports), 0, [], false);
      hidden("_post", (data, transfer) => {
        const ports = portsIn(transfer);
        if (scope) return deliver(scope.clone(data, transfer), ports);
        waiting.push([clone(data, transfer), ports]);
      });
      hidden("_end", () => {
        if (plan.timers) end(this, plan);
        plan.ended = true;
      });
      for (const type of ["message", "messageerror", "error"]) this["on" + type] = null;
      const host = {
        post: (data, transfer) => {
          const ports = portsIn(transfer);
          const copy = clone(data, transfer);
          addTimer(() => plan.ended || this.dispatchEvent(new MessageEvent("message", { data: copy, ports })), 0, [], false);
        },
        close: () => this._end(),
      };
      // Bad addresses fail at once, everything else later.
      plan = begin(this, url, options, tellOf(this));
      run(this, plan, host, (made) => {
        scope = made;
        for (const [data, ports] of waiting) deliver(scope.clone(data), ports);
        waiting = [];
      });
    }
    postMessage(data, transfer) {
      if (!arguments.length) throw new TypeError("postMessage needs a message");
      this._post(data, transfer);
    }
    terminate() {
      this._end();
    }
  }
  // Plans a worker. `tell` hears what goes wrong.
  function begin(owner, address, { type = "classic", name = "" } = {}, tell) {
    const url = F.resolve(String(address), null) ?? (/^(blob|data):/.test(address) ? String(address) : null);
    if (!url) throw new DOMException(`"${address}" is not a URL`, "SyntaxError");
    if (!/^(blob|data):/.test(url) && new URL(url).origin !== I.window.origin) throw new DOMException(`A worker cannot be loaded from ${new URL(url).origin}`, "SecurityError");
    if (running.size >= MAX_WORKERS) throw new DOMException("There are too many workers", "NotSupportedError");
    running.add(owner);
    return { url, type, name: String(name), tell, timers: new Set(), ended: false };
  }

  const shared = new Map();
  class SharedWorker extends EventTarget {
    constructor(address, options) {
      super();
      const name = typeof options === "string" ? options : (options?.name ?? "");
      const key = `${name} ${F.resolve(String(address), null)}`;
      const { port1, port2 } = new MessageChannel();
      this.port = port1;
      this.onerror = null;
      let made = shared.get(key);
      if (!made) {
        shared.set(key, (made = { scope: null, waiting: [] }));
        const plan = begin(this, address, { ...(typeof options === "object" ? options : {}), name }, tellOf(this));
        run(this, plan, { shared: true, post() {}, close: () => end(this, plan) }, (scope) => {
          made.scope = scope;
          for (const port of made.waiting) scope.connect(port);
        });
      }
      if (made.scope) made.scope.connect(port2);
      else made.waiting.push(port2);
    }
  }

  // ------------------------------------------------ the worker's side
  // Names of the page a worker does not have.
  const PAGE_ONLY =
    /^(HTML|SVG|MathML|CSS|DOM(Parser|TokenList|StringMap)|Range$|Selection$|Node|Tree|XMLSerializer|Mutation|Resize|Intersection|Attr$|Text$|Comment$|Element$|Document|Shadow|NamedNodeMap|CharacterData|Window$|Screen$|History$|Navigator$|Location$|Animation|Image$|Audio$|Option$|(Mouse|Keyboard|Pointer|Touch|Wheel|Drag|Input|Clipboard|Composition|Submit|PopState|HashChange|PageTransition|Storage|Focus|UI)Event$)/;
  const PAGE_NAMES =
    "window document parent top frames opener frameElement length alert confirm prompt print open stop focus blur moveTo moveBy resizeTo resizeBy scroll scrollTo scrollBy getComputedStyle getSelection matchMedia localStorage sessionStorage history screen visualViewport customElements requestIdleCallback cancelIdleCallback innerWidth innerHeight outerWidth outerHeight scrollX scrollY pageXOffset pageYOffset screenX screenY screenLeft screenTop devicePixelRatio onload Worker SharedWorker";
  function enter(host) {
    const self = globalThis;
    I.setHost(host);
    const base = /^(blob|data):/.test(host.url) ? I.location.href : host.url;
    // Addresses are relative to the worker's script.
    const against = (url) => {
      try {
        return new URL(url, base).href;
      } catch {
        return url;
      }
    };
    const { resolve } = F;
    F.resolve = (url, from) => resolve(url, from ?? base);
    for (const name of ["fetch", "connect"]) {
      const call = F[name];
      F[name] = (url, ...args) => call(against(url), ...args);
    }
    F.glNew = () => 0;
    for (const name of Object.getOwnPropertyNames(self)) {
      if (PAGE_ONLY.test(name) || PAGE_NAMES.split(" ").includes(name)) delete self[name];
    }
    const kind = host.shared ? "SharedWorkerGlobalScope" : "DedicatedWorkerGlobalScope";
    class WorkerGlobalScope extends EventTarget {
      static [Symbol.hasInstance](v) {
        return v === self;
      }
    }
    const classes = { WorkerGlobalScope, [kind]: class extends WorkerGlobalScope {} };
    for (const [name, C] of Object.entries(classes)) {
      Object.defineProperty(C, "name", { value: name });
      Object.defineProperty(self, name, { value: C, writable: true, configurable: true });
    }
    Object.defineProperty(self, Symbol.toStringTag, { value: kind, configurable: true });
    const parts = new URL(host.url);
    const location = Object.freeze(Object.fromEntries("href origin protocol host hostname port pathname search hash".split(" ").map((k) => [k, parts[k]])));
    const define = (name, value) => Object.defineProperty(self, name, { value, writable: true, configurable: true, enumerable: true });
    define("location", Object.assign(Object.create({ toString: () => host.url }), location));
    define("name", host.name);
    define("close", () => host.close());
    define("importScripts", (...urls) => {
      for (const address of urls) {
        const url = against(address);
        const blob = /^blob:/.test(url) && host.blobAt(url);
        const source = blob ? F.decode(I.latin1(blob._b)) : F.importScript(url);
        if (source === null || source === undefined) throw new DOMException(`${url} could not be loaded`, "NetworkError");
        F.runScript(source, url);
      }
    });
    for (const type of host.shared ? ["connect", "error"] : ["message", "messageerror", "error"]) define("on" + type, null);
    if (!host.shared) {
      define("postMessage", (data, transfer) => host.post(data, transfer));
    }
    const guarded = (work) => {
      try {
        return work();
      } catch (error) {
        host.failed(error);
      }
    };
    return {
      clone,
      run: (source, url) => guarded(() => F.runScript(source, url)),
      module: (url, source) => F.runModule(url, source ?? null),
      receive: (data, ports) => guarded(() => self.dispatchEvent(new MessageEvent("message", { data, ports }))),
      connect: (port) => addTimer(() => self.dispatchEvent(new MessageEvent("connect", { data: "", ports: [port], source: port })), 0, [], false),
    };
  }

  I.provide("realm", { Worker, SharedWorker, enter, arrived });
});
