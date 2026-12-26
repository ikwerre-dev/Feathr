// XPath 1.0, for `document.evaluate`. Loaded when a page of developer tools
// first uses it.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { document, window, Node } = I;
  // Parentheses and predicates nest, and so do calls here.
  const DEEPEST = 100;
  const fail = (text) => {
    throw new window.DOMException(`The string '${text}' is not a valid XPath expression.`, "SyntaxError");
  };

  // -------------------------------------------------------------- values
  // Attributes have no nodes of their own here.
  const attribute = (el, name) => ({ nodeType: 2, nodeName: name, name, localName: name, value: el.getAttribute(name), nodeValue: el.getAttribute(name), textContent: el.getAttribute(name), ownerElement: el });
  const textOf = (node) => (node.nodeType === 9 ? (node.documentElement?.textContent ?? "") : (node.textContent ?? ""));
  const string = (v) => (Array.isArray(v) ? (v.length ? textOf(v[0]) : "") : String(v));
  const number = (v) => {
    if (typeof v === "boolean") return Number(v);
    if (typeof v === "number") return v;
    const text = string(v).trim();
    return /^-?(\d+(\.\d*)?|\.\d+)$/.test(text) ? Number(text) : NaN;
  };
  const boolean = (v) => (Array.isArray(v) ? v.length > 0 : !!v);
  const same = (a, b) => a === b || (a.nodeType === 2 && b.nodeType === 2 && a.ownerElement === b.ownerElement && a.name === b.name);
  function before(a, b) {
    const [x, y] = [a.ownerElement && a.nodeType === 2 ? a.ownerElement : a, b.ownerElement && b.nodeType === 2 ? b.ownerElement : b];
    if (x === y) return a.nodeType === 2 ? (b.nodeType === 2 ? 0 : 1) : b.nodeType === 2 ? -1 : 0;
    return x.compareDocumentPosition(y) & 4 ? -1 : 1;
  }
  function ordered(nodes) {
    const seen = new Set();
    const attributes = [];
    const unique = nodes.filter((n) => {
      if (n.nodeType === 2) return !attributes.some((a) => same(a, n)) && attributes.push(n);
      return !seen.has(n) && seen.add(n);
    });
    return unique.sort(before);
  }
  function compare(op, a, b) {
    const test = {
      "=": (x, y) => x === y,
      "!=": (x, y) => x !== y,
      "<": (x, y) => x < y,
      ">": (x, y) => x > y,
      "<=": (x, y) => x <= y,
      ">=": (x, y) => x >= y,
    }[op];
    const equality = op === "=" || op === "!=";
    if (typeof a === "boolean" || typeof b === "boolean") return equality ? test(boolean(a), boolean(b)) : test(number(a), number(b));
    const lists = [a, b].map((v) => (Array.isArray(v) ? v.map(textOf) : [v]));
    const numeric = !equality || typeof a === "number" || typeof b === "number";
    return lists[0].some((x) => lists[1].some((y) => (numeric ? test(number(x), number(y)) : test(String(x), String(y)))));
  }

  // ---------------------------------------------------------------- axes
  function* down(node) {
    for (const child of node.childNodes ?? []) {
      yield child;
      yield* down(child);
    }
  }
  function* up(node) {
    for (let n = node.nodeType === 2 ? node.ownerElement : node.parentNode; n; n = n.parentNode) yield n;
  }
  const AXES = {
    child: (n) => n.childNodes ?? [],
    descendant: down,
    "descendant-or-self": function* (n) {
      yield n;
      yield* down(n);
    },
    parent: (n) => [...up(n)].slice(0, 1),
    ancestor: up,
    "ancestor-or-self": function* (n) {
      yield n;
      yield* up(n);
    },
    self: (n) => [n],
    attribute: (n) => (n.nodeType === 1 ? n.getAttributeNames().map((name) => attribute(n, name)) : []),
    *"following-sibling"(n) {
      for (let s = n.nextSibling; s; s = s.nextSibling) yield s;
    },
    *"preceding-sibling"(n) {
      for (let s = n.previousSibling; s; s = s.previousSibling) yield s;
    },
    *following(n) {
      for (const from of [n, ...up(n)]) for (let s = from.nextSibling; s; s = s.nextSibling) yield* AXES["descendant-or-self"](s);
    },
    *preceding(n) {
      for (const from of [n, ...up(n)]) for (let s = from.previousSibling; s; s = s.previousSibling) yield* [...AXES["descendant-or-self"](s)].reverse();
    },
    namespace: () => [],
  };

  // ----------------------------------------------------------- functions
  const words = (text) => text.replace(/[ \t\r\n]+/g, " ").replace(/^ | $/g, "");
  const FUNCTIONS = {
    last: (c) => c.size,
    position: (c) => c.position,
    count: (c, set) => (Array.isArray(set) ? set.length : fail("count")),
    id: (c, v) => ordered((Array.isArray(v) ? v.map(textOf).join(" ") : string(v)).split(/\s+/).map((id) => document.getElementById(id)).filter(Boolean)),
    "local-name": (c, set = [c.node]) => set[0]?.localName ?? "",
    name: (c, set = [c.node]) => (set[0] ? (set[0].localName ?? "") : ""),
    "namespace-uri": (c, set = [c.node]) => set[0]?.namespaceURI ?? "",
    string: (c, v = [c.node]) => string(v),
    concat: (c, ...all) => all.map(string).join(""),
    "starts-with": (c, a, b) => string(a).startsWith(string(b)),
    contains: (c, a, b) => string(a).includes(string(b)),
    "substring-before": (c, a, b) => string(a).slice(0, Math.max(0, string(a).indexOf(string(b)))),
    "substring-after": (c, a, b) => (string(a).includes(string(b)) ? string(a).slice(string(a).indexOf(string(b)) + string(b).length) : ""),
    substring(c, text, from, length = Infinity) {
      const start = Math.round(number(from));
      const end = start + Math.round(number(length));
      return [...string(text)].filter((_, i) => i + 1 >= start && i + 1 < end).join("");
    },
    "string-length": (c, v = [c.node]) => [...string(v)].length,
    "normalize-space": (c, v = [c.node]) => words(string(v)),
    translate(c, text, from, to) {
      const [a, b] = [[...string(from)], [...string(to)]];
      return [...string(text)].map((ch) => (a.includes(ch) ? (b[a.indexOf(ch)] ?? "") : ch)).join("");
    },
    boolean: (c, v) => boolean(v),
    not: (c, v) => !boolean(v),
    true: () => true,
    false: () => false,
    lang: (c, v) => {
      const el = c.node.nodeType === 1 ? c.node : c.node.parentElement;
      const lang = (el?.closest("[lang]")?.getAttribute("lang") ?? "").toLowerCase();
      const wanted = string(v).toLowerCase();
      return lang === wanted || lang.startsWith(`${wanted}-`);
    },
    number: (c, v = [c.node]) => number(v),
    sum: (c, set) => set.reduce((all, n) => all + number(textOf(n)), 0),
    floor: (c, v) => Math.floor(number(v)),
    ceiling: (c, v) => Math.ceil(number(v)),
    round: (c, v) => Math.round(number(v)),
  };

  // -------------------------------------------------------------- parser
  // Makes a function of the context `{ node, position, size }`.
  function compile(source) {
    const TOKEN = /\s*(\/\/|::|\.\.|!=|<=|>=|\d+(?:\.\d*)?|\.\d+|[()[\]@,|+\-*/=<>.]|"[^"]*"|'[^']*'|[\p{L}_][\p{L}\p{N}_.-]*(?::(?!:)(?:\*|[\p{L}_][\p{L}\p{N}_.-]*))?)/uy;
    const tokens = [];
    const text = source.trimEnd();
    while (TOKEN.lastIndex < text.length) {
      const match = TOKEN.exec(text);
      if (!match) fail(source);
      const last = tokens.at(-1);
      // After an operand, these are operators rather than names.
      const operator = last !== undefined && !last.operator && !/^(::|[@([,])$/.test(last.text) && /^(\*|and|or|div|mod)$/.test(match[1]);
      tokens.push({ text: match[1], operator: operator || /^(\/\/?|!=|[<>]=?|[|+=-])$/.test(match[1]), word: operator });
    }
    let at = 0;
    let depth = 0;
    const peek = (ahead = 0) => tokens[at + ahead]?.text;
    const take = (wanted) => (peek() === wanted ? !!++at : false);
    const need = (wanted) => take(wanted) || fail(source);
    // Whether an operator is next. `*` may also stand for any name.
    const operator = (...names) => {
      const token = tokens[at];
      if (!token?.operator || !names.includes(token.text)) return null;
      at++;
      return token.text;
    };
    const chain = (next, names, apply) => () => {
      let left = next();
      for (let op; (op = operator(...names)); ) {
        const [a, b, by] = [left, next(), op];
        left = (c) => apply(by, a, b, c);
      }
      return left;
    };
    const expression = () => {
      if (++depth > DEEPEST) fail(source);
      const made = or();
      depth--;
      return made;
    };
    const union = chain(path, ["|"], (_, a, b, c) => ordered([...a(c), ...b(c)]));
    const unary = () => {
      let negative = 0;
      while (operator("-")) negative++;
      const value = union();
      return negative ? (c) => (negative % 2 ? -number(value(c)) : number(value(c))) : value;
    };
    const times = chain(unary, ["*", "div", "mod"], (op, a, b, c) => {
      const [x, y] = [number(a(c)), number(b(c))];
      return op === "*" ? x * y : op === "div" ? x / y : x % y;
    });
    const plus = chain(times, ["+", "-"], (op, a, b, c) => number(a(c)) + (op === "+" ? 1 : -1) * number(b(c)));
    const relation = chain(plus, ["<", ">", "<=", ">="], (op, a, b, c) => compare(op, a(c), b(c)));
    const equality = chain(relation, ["=", "!="], (op, a, b, c) => compare(op, a(c), b(c)));
    const and = chain(equality, ["and"], (_, a, b, c) => boolean(a(c)) && boolean(b(c)));
    const or = chain(and, ["or"], (_, a, b, c) => boolean(a(c)) || boolean(b(c)));

    function predicates() {
      const all = [];
      while (take("[")) {
        all.push(expression());
        need("]");
      }
      return all;
    }
    function filter(nodes, tests) {
      for (const test of tests) {
        const size = nodes.length;
        nodes = nodes.filter((node, i) => {
          const value = test({ node, position: i + 1, size });
          return typeof value === "number" ? value === i + 1 : boolean(value);
        });
      }
      return nodes;
    }
    const isStep = () => {
      const token = tokens[at];
      return !!token && !token.operator && (/^(\.\.?|@|\*)$/.test(token.text) || /^[\p{L}_]/u.test(token.text));
    };
    function step() {
      if (take(".")) return (nodes) => nodes;
      if (take("..")) return (nodes) => ordered(nodes.flatMap((n) => AXES.parent(n)));
      let axis = "child";
      if (take("@")) axis = "attribute";
      else if (peek(1) === "::") {
        axis = peek();
        at += 2;
        if (!Object.hasOwn(AXES, axis)) fail(source);
      }
      const name = peek() ?? fail(source);
      at++;
      let fits;
      if (take("(")) {
        const only = { node: 0, text: 3, comment: 8, "processing-instruction": 7 }[name] ?? fail(source);
        if (name === "processing-instruction" && peek() !== ")") at++;
        need(")");
        fits = (n) => !only || n.nodeType === only;
      } else {
        const kind = axis === "attribute" ? 2 : 1;
        const local = name.slice(name.indexOf(":") + 1);
        if (name !== "*" && !/^[\p{L}_]/u.test(name)) fail(source);
        // Names of HTML elements are the same in any case.
        fits = (n) => n.nodeType === kind && (local === "*" || n.localName === local || n.localName === local.toLowerCase());
      }
      const tests = predicates();
      return (nodes) => {
        const found = nodes.flatMap((n) => filter([...AXES[axis](n)].filter(fits), tests));
        return nodes.length > 1 || /^(ancestor|preceding)/.test(axis) ? ordered(found) : found;
      };
    }
    function steps(first) {
      const all = first ? [first] : [];
      const everywhere = (nodes) => ordered(nodes.flatMap((n) => [...AXES["descendant-or-self"](n)]));
      for (let op; (op = operator("/", "//")); ) {
        if (op === "//") all.push(everywhere);
        all.push(step());
      }
      return (nodes) => all.reduce((now, next) => next(now), nodes);
    }
    function path() {
      const token = peek() ?? fail(source);
      if (token === "/" || token === "//") {
        const root = (c) => {
          const ups = [...up(c.node)];
          return [ups.at(-1) ?? c.node];
        };
        if (token === "/") {
          at++;
          if (!isStep()) return root;
          const all = steps(step());
          return (c) => all(root(c));
        }
        const all = steps();
        return (c) => all(root(c));
      }
      const isCall = peek(1) === "(" && !/^(node|text|comment|processing-instruction)$/.test(token);
      if (token !== "(" && !/^["'\d]|^\.\d/.test(token) && !isCall) {
        if (!isStep()) fail(source);
        const all = steps(step());
        return (c) => all([c.node]);
      }
      let value;
      at++;
      if (token === "(") {
        value = expression();
        need(")");
      } else if (isCall) {
        const call = Object.hasOwn(FUNCTIONS, token) ? FUNCTIONS[token] : fail(source);
        need("(");
        const args = [];
        if (!take(")")) {
          do args.push(expression());
          while (take(","));
          need(")");
        }
        value = (c) => call(c, ...args.map((arg) => arg(c)));
      } else {
        const constant = /^["']/.test(token) ? token.slice(1, -1) : Number(token);
        value = () => constant;
      }
      const tests = predicates();
      const more = /^\/\/?$/.test(peek() ?? "") ? steps() : null;
      if (!tests.length && !more) return value;
      return (c) => {
        const nodes = value(c);
        if (!Array.isArray(nodes)) fail(source);
        const left = filter(nodes, tests);
        return more ? more(left) : left;
      };
    }
    const made = expression();
    if (at < tokens.length) fail(source);
    return made;
  }

  // ----------------------------------------------------------------- API
  const TYPES = ["ANY_TYPE", "NUMBER_TYPE", "STRING_TYPE", "BOOLEAN_TYPE", "UNORDERED_NODE_ITERATOR_TYPE", "ORDERED_NODE_ITERATOR_TYPE", "UNORDERED_NODE_SNAPSHOT_TYPE", "ORDERED_NODE_SNAPSHOT_TYPE", "ANY_UNORDERED_NODE_TYPE", "FIRST_ORDERED_NODE_TYPE"];
  class XPathResult {
    #value;
    #next = 0;
    constructor(value, type) {
      this.resultType = type || (Array.isArray(value) ? 4 : { number: 1, string: 2, boolean: 3 }[typeof value]);
      if (this.resultType >= 4 && !Array.isArray(value)) throw new TypeError("The expression does not evaluate to nodes.");
      this.#value = value;
      this.invalidIteratorState = false;
    }
    get numberValue() {
      return number(this.#value);
    }
    get stringValue() {
      return string(this.#value);
    }
    get booleanValue() {
      return boolean(this.#value);
    }
    get singleNodeValue() {
      return this.#value[0] ?? null;
    }
    get snapshotLength() {
      return this.#value.length;
    }
    snapshotItem(i) {
      return this.#value[i] ?? null;
    }
    iterateNext() {
      return this.#value[this.#next++] ?? null;
    }
  }
  TYPES.forEach((name, value) => (XPathResult[name] = XPathResult.prototype[name] = value));

  const recent = new Map();
  function evaluate(source, node, resolver, type = 0) {
    source = String(source);
    let expression = recent.get(source);
    if (!expression) {
      expression = compile(source);
      if (recent.size >= 100) recent.clear();
      recent.set(source, expression);
    }
    if (!(node instanceof Node) && node?.nodeType !== 2) throw new TypeError("The context is not a node.");
    return new XPathResult(expression({ node, position: 1, size: 1 }), type);
  }
  I.provide("xpath", { XPathResult, evaluate });
});
