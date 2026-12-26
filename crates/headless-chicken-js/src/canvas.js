// Pictures: `<canvas>` in two dimensions, images and their pixels. Loaded
// into a page the first time a script draws or loads an image.
//
// Commands are collected and drawn at once when something needs the result;
// see `Painter::draw` in the render crate for what the numbers mean.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, document, window, Event, EventTarget, latin1, chunk, addTimer } = I;
  const fail = (message, name) => new DOMException(message, name);
  const finite = (...values) => values.every(Number.isFinite);

  // ------------------------------------------------------------- matrices
  const ONE = [1, 0, 0, 1, 0, 0];
  const times = (m, n) => [
    m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1],
    m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3],
    m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5],
  ];
  const inverse = (m) => {
    const d = m[0] * m[3] - m[1] * m[2];
    if (!d) return null;
    return [m[3] / d, -m[1] / d, -m[2] / d, m[0] / d, (m[2] * m[5] - m[3] * m[4]) / d, (m[1] * m[4] - m[0] * m[5]) / d];
  };
  const matrixOf = (v) => (v ? [v.a ?? v.m11 ?? 1, v.b ?? v.m12 ?? 0, v.c ?? v.m21 ?? 0, v.d ?? v.m22 ?? 1, v.e ?? v.m41 ?? 0, v.f ?? v.m42 ?? 0] : ONE);
  const NAMES = ["a", "b", "c", "d", "e", "f"];
  class DOMMatrix {
    constructor(init) {
      let m = ONE;
      if (Array.isArray(init) || ArrayBuffer.isView(init)) m = init.length === 16 ? [init[0], init[1], init[4], init[5], init[12], init[13]] : [...init];
      else if (typeof init === "string" && init && init !== "none") m = /matrix\(([^)]+)\)/.exec(init)?.[1].split(",").map(Number) ?? ONE;
      NAMES.forEach((k, i) => (this[k] = m[i]));
    }
    static fromMatrix(m) { return new DOMMatrix(matrixOf(m)); }
    static fromFloat32Array(m) { return new DOMMatrix(m); }
    static fromFloat64Array(m) { return new DOMMatrix(m); }
    get _m() { return NAMES.map((k) => this[k]); }
    get m11() { return this.a; } get m12() { return this.b; } get m21() { return this.c; } get m22() { return this.d; } get m41() { return this.e; } get m42() { return this.f; }
    get m13() { return 0; } get m14() { return 0; } get m23() { return 0; } get m24() { return 0; } get m31() { return 0; } get m32() { return 0; } get m33() { return 1; } get m34() { return 0; } get m43() { return 0; } get m44() { return 1; }
    get is2D() { return true; }
    get isIdentity() { return this._m.every((v, i) => v === ONE[i]); }
    multiply(o) { return new DOMMatrix(times(this._m, matrixOf(o))); }
    translate(x = 0, y = 0) { return new DOMMatrix(times(this._m, [1, 0, 0, 1, x, y])); }
    scale(x = 1, y = x) { return new DOMMatrix(times(this._m, [x, 0, 0, y, 0, 0])); }
    rotate(x = 0, _y, z) {
      const t = ((z ?? x) * Math.PI) / 180;
      return new DOMMatrix(times(this._m, [Math.cos(t), Math.sin(t), -Math.sin(t), Math.cos(t), 0, 0]));
    }
    skewX(a = 0) { return new DOMMatrix(times(this._m, [1, 0, Math.tan((a * Math.PI) / 180), 1, 0, 0])); }
    skewY(a = 0) { return new DOMMatrix(times(this._m, [1, Math.tan((a * Math.PI) / 180), 0, 1, 0, 0])); }
    flipX() { return this.scale(-1, 1); }
    flipY() { return this.scale(1, -1); }
    inverse() { return new DOMMatrix(inverse(this._m) ?? Array(6).fill(NaN)); }
    transformPoint({ x = 0, y = 0 } = {}) { return new DOMPoint(this.a * x + this.c * y + this.e, this.b * x + this.d * y + this.f); }
    toFloat32Array() { return new Float32Array([this.a, this.b, 0, 0, this.c, this.d, 0, 0, 0, 0, 1, 0, this.e, this.f, 0, 1]); }
    toFloat64Array() { return new Float64Array(this.toFloat32Array()); }
    toString() { return `matrix(${this._m.join(", ")})`; }
  }
  const into = (name) => function (...args) { return Object.assign(this, this[name](...args)); };
  for (const k of ["multiply", "translate", "scale", "rotate", "skewX", "skewY"]) DOMMatrix.prototype[k + "Self"] = into(k);
  DOMMatrix.prototype.preMultiplySelf = function (o) { return Object.assign(this, DOMMatrix.fromMatrix(o).multiply(this)); };
  DOMMatrix.prototype.invertSelf = into("inverse");
  class DOMPoint {
    constructor(x = 0, y = 0, z = 0, w = 1) { Object.assign(this, { x, y, z, w }); }
    static fromPoint({ x, y, z, w } = {}) { return new DOMPoint(x, y, z, w); }
    matrixTransform(m) { return DOMMatrix.fromMatrix(m).transformPoint(this); }
  }

  // ---------------------------------------------------------------- paths
  // Segments as numbers: 0 move x y, 1 line x y, 2 quad, 3 cubic, 4 close.
  const SIZES = [2, 2, 4, 6, 0];
  class Shape {
    constructor() {
      this.count = 0;
      this.data = [];
      this.shared = false;
      this.x = this.y = this.startX = this.startY = 0;
    }
    // Written out, as pages call this a million times.
    add(m, kind, a, b, c, d, e, f) {
      // What was drawn with these points keeps them.
      if (this.shared) {
        this.data = this.data.slice();
        this.shared = false;
      }
      const { data } = this;
      if (kind === 4) {
        if (!this.count) return;
        data.push(4);
        this.x = this.startX;
        this.y = this.startY;
      } else {
        // A sum with a value that is not finite is not finite either.
        let sum = a + b;
        if (kind > 1) sum += c + d;
        if (kind > 2) sum += e + f;
        if (sum - sum !== 0) return;
        if (!this.count && kind !== 0) this.add(m, 0, a, b);
        const plain = m === ONE;
        if (plain) data.push(kind, a, b);
        else data.push(kind, m[0] * a + m[2] * b + m[4], m[1] * a + m[3] * b + m[5]);
        if (kind > 1) {
          if (plain) data.push(c, d);
          else data.push(m[0] * c + m[2] * d + m[4], m[1] * c + m[3] * d + m[5]);
          a = c;
          b = d;
        }
        if (kind > 2) {
          if (plain) data.push(e, f);
          else data.push(m[0] * e + m[2] * f + m[4], m[1] * e + m[3] * f + m[5]);
          a = e;
          b = f;
        }
        this.x = a;
        this.y = b;
        if (kind === 0) {
          this.startX = a;
          this.startY = b;
        }
      }
      this.count++;
    }
    mapped(m) {
      const out = new Shape();
      out.count = this.count;
      const { data } = this;
      for (let i = 0; i < data.length; ) {
        const kind = data[i++];
        out.data.push(kind);
        for (const end = i + SIZES[kind]; i < end; i += 2) out.data.push(m[0] * data[i] + m[2] * data[i + 1] + m[4], m[1] * data[i] + m[3] * data[i + 1] + m[5]);
      }
      return out;
    }
    // Straight lines close to the shape, as lists of points.
    lines() {
      const out = [];
      let [x, y] = [0, 0];
      let line = null;
      const { data } = this;
      for (let i = 0; i < data.length; ) {
        const kind = data[i++];
        const p = data.slice(i, (i += SIZES[kind]));
        if (kind === 0) out.push((line = [[...p]]));
        else if (kind === 1) line.push([...p]);
        else if (kind === 4) line.push([...line[0]]);
        else {
          for (let s = 1; s <= 24; s++) {
            const t = s / 24;
            const u = 1 - t;
            line.push([0, 1].map((k) => {
              const from = k ? y : x;
              return kind === 2 ? u * u * from + 2 * u * t * p[k] + t * t * p[2 + k] : u ** 3 * from + 3 * u * u * t * p[k] + 3 * u * t * t * p[2 + k] + t ** 3 * p[4 + k];
            }));
          }
        }
        [x, y] = line[line.length - 1];
      }
      return out;
    }
  }
  function ellipse(shape, m, x, y, rx, ry, turn, from, to, back = false) {
    if (!Number.isFinite(x + y + rx + ry + turn + from + to)) return;
    if (rx < 0 || ry < 0) throw fail("The radius is negative", "IndexSizeError");
    const full = 2 * Math.PI;
    let sweep = back ? from - to : to - from;
    if (sweep >= full) sweep = full;
    else sweep = ((sweep % full) + full) % full;
    if (back) sweep = -sweep;
    const parts = Math.max(1, Math.ceil(Math.abs(sweep) / (Math.PI / 2) - 1e-9));
    const step = sweep / parts;
    const k = (4 / 3) * Math.tan(step / 4);
    const [cos, sin] = [Math.cos(turn), Math.sin(turn)];
    const [xx, xy, yx, yy] = [rx * cos, rx * sin, -ry * sin, ry * cos];
    let c1 = Math.cos(from);
    let s1 = Math.sin(from);
    shape.add(m, shape.count ? 1 : 0, x + c1 * xx + s1 * yx, y + c1 * xy + s1 * yy);
    for (let i = 1; i <= parts; i++) {
      const c2 = Math.cos(from + i * step);
      const s2 = Math.sin(from + i * step);
      const [px, py, qx, qy] = [c1 - k * s1, s1 + k * c1, c2 + k * s2, s2 - k * c2];
      shape.add(m, 3, x + px * xx + py * yx, y + px * xy + py * yy, x + qx * xx + qy * yx, y + qx * xy + qy * yy, x + c2 * xx + s2 * yx, y + c2 * xy + s2 * yy);
      c1 = c2;
      s1 = s2;
    }
  }
  // The methods that paths and contexts share. `_shape` and `_matrix` differ.
  const pathMethods = {
    moveTo(x, y) { this._shape.add(this._matrix, 0, +x, +y); },
    lineTo(x, y) { this._shape.add(this._matrix, 1, +x, +y); },
    quadraticCurveTo(...p) { this._shape.add(this._matrix, 2, ...p.slice(0, 4).map(Number)); },
    bezierCurveTo(...p) { this._shape.add(this._matrix, 3, ...p.slice(0, 6).map(Number)); },
    closePath() { if (this._shape.count) this._shape.add(this._matrix, 4); },
    rect(x, y, w, h) {
      const [s, m] = [this._shape, this._matrix];
      s.add(m, 0, +x, +y);
      s.add(m, 1, x + +w, +y);
      s.add(m, 1, x + +w, y + +h);
      s.add(m, 1, +x, y + +h);
      s.add(m, 4);
      s.add(m, 0, +x, +y);
    },
    roundRect(x, y, w, h, radii = 0) {
      const list = (Array.isArray(radii) ? radii : [radii]).map((r) => (typeof r === "object" && r ? [r.x ?? 0, r.y ?? 0] : [+r, +r]));
      if (!finite(x, y, w, h, ...list.flat())) return;
      if (list.flat().some((r) => r < 0)) throw new RangeError("The radius is negative");
      const [a, b = a, c = a, d = b] = list;
      const fit = Math.min(1, ...[[a[0] + b[0], w], [c[0] + d[0], w], [a[1] + d[1], h], [b[1] + c[1], h]].map(([sum, side]) => (sum ? Math.abs(side) / sum : 1)));
      const [sx, sy] = [Math.sign(w) || 1, Math.sign(h) || 1];
      const corners = [a, b, c, d].map(([p, q]) => [p * fit * sx, q * fit * sy]);
      const [s, m] = [this._shape, this._matrix];
      const k = 0.5522847498;
      const [[ax, ay], [bx, by], [cx, cy], [dx, dy]] = corners;
      s.add(m, 0, x + ax, y);
      s.add(m, 1, x + w - bx, y);
      s.add(m, 3, x + w - bx * (1 - k), y, x + w, y + by * (1 - k), x + w, y + by);
      s.add(m, 1, x + w, y + h - cy);
      s.add(m, 3, x + w, y + h - cy * (1 - k), x + w - cx * (1 - k), y + h, x + w - cx, y + h);
      s.add(m, 1, x + dx, y + h);
      s.add(m, 3, x + dx * (1 - k), y + h, x, y + h - dy * (1 - k), x, y + h - dy);
      s.add(m, 1, x, y + ay);
      s.add(m, 3, x, y + ay * (1 - k), x + ax * (1 - k), y, x + ax, y);
      s.add(m, 4);
      s.add(m, 0, x, y);
    },
    arc(x, y, r, from, to, back) { ellipse(this._shape, this._matrix, +x, +y, +r, +r, 0, +from, +to, back); },
    ellipse(x, y, rx, ry, turn, from, to, back) { ellipse(this._shape, this._matrix, +x, +y, +rx, +ry, +turn, +from, +to, back); },
    arcTo(x1, y1, x2, y2, r) {
      if (!finite(x1, y1, x2, y2, r)) return;
      if (r < 0) throw fail("The radius is negative", "IndexSizeError");
      const [s, m] = [this._shape, this._matrix];
      if (!s.count) s.add(m, 0, x1, y1);
      const [ax, ay, bx, by] = [s.x - x1, s.y - y1, x2 - x1, y2 - y1];
      const [la, lb] = [Math.hypot(ax, ay), Math.hypot(bx, by)];
      const cross = ax * by - ay * bx;
      if (!la || !lb || !r || Math.abs(cross) < 1e-9 * la * lb) return s.add(m, 1, x1, y1);
      const half = Math.acos(Math.max(-1, Math.min(1, (ax * bx + ay * by) / (la * lb)))) / 2;
      const along = r / Math.tan(half);
      const [px, py] = [x1 + (ax / la) * along, y1 + (ay / la) * along];
      const [qx, qy] = [x1 + (bx / lb) * along, y1 + (by / lb) * along];
      const far = r / Math.sin(half);
      const [mx, my] = [ax / la + bx / lb, ay / la + by / lb];
      const n = Math.hypot(mx, my);
      const [cx, cy] = [x1 + (mx / n) * far, y1 + (my / n) * far];
      s.add(m, 1, px, py);
      ellipse(s, m, cx, cy, r, r, 0, Math.atan2(py - cy, px - cx), Math.atan2(qy - cy, qx - cx), cross > 0);
    },
  };
  // SVG path data.
  function parsePath(target, text) {
    const tokens = String(text).match(/[a-z]|[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi) ?? [];
    let i = 0;
    let command = "";
    let [x, y, cx, cy] = [0, 0, 0, 0];
    const [s, m] = [target._shape, ONE];
    const number = () => Number(tokens[i++]);
    while (i < tokens.length) {
      if (/[a-z]/i.test(tokens[i])) command = tokens[i++];
      else if (!command) return;
      const relative = command >= "a";
      const [ox, oy] = relative ? [x, y] : [0, 0];
      const point = () => [ox + number(), oy + number()];
      const kind = command.toUpperCase();
      const previous = [cx, cy];
      let smooth = null;
      if (kind === "Z") {
        s.add(m, 4);
        [x, y] = [s.startX, s.startY];
        command = "";
      } else if (kind === "M") {
        [x, y] = point();
        s.add(m, 0, x, y);
        command = relative ? "l" : "L";
      } else if (kind === "L") {
        [x, y] = point();
        s.add(m, 1, x, y);
      } else if (kind === "H" || kind === "V") {
        if (kind === "H") x = ox + number();
        else y = oy + number();
        s.add(m, 1, x, y);
      } else if (kind === "C" || kind === "S") {
        const first = kind === "C" ? point() : target._cubic ? [2 * x - previous[0], 2 * y - previous[1]] : [x, y];
        const second = point();
        [x, y] = point();
        s.add(m, 3, ...first, ...second, x, y);
        [cx, cy] = second;
        smooth = "cubic";
      } else if (kind === "Q" || kind === "T") {
        const control = kind === "Q" ? point() : target._quad ? [2 * x - previous[0], 2 * y - previous[1]] : [x, y];
        [x, y] = point();
        s.add(m, 2, ...control, x, y);
        [cx, cy] = control;
        smooth = "quad";
      } else if (kind === "A") {
        const [rx, ry, turn] = [Math.abs(number()), Math.abs(number()), (number() * Math.PI) / 180];
        // The two flags may be written without a space after them.
        const flag = () => {
          const token = tokens[i];
          if (token?.length > 1 && /^[01]/.test(token)) {
            tokens[i] = token.slice(1);
            return token[0] === "1";
          }
          return tokens[i++] === "1";
        };
        const [large, sweep] = [flag(), flag()];
        const [nx, ny] = point();
        svgArc(s, x, y, rx, ry, turn, large, sweep, nx, ny);
        [x, y] = [nx, ny];
      } else return;
      target._cubic = smooth === "cubic";
      target._quad = smooth === "quad";
      if (!finite(x, y)) return;
    }
  }
  function svgArc(s, x, y, rx, ry, turn, large, sweep, nx, ny) {
    if (!rx || !ry) return s.add(ONE, 1, nx, ny);
    if (x === nx && y === ny) return;
    const [cos, sin] = [Math.cos(turn), Math.sin(turn)];
    const [hx, hy] = [(x - nx) / 2, (y - ny) / 2];
    const [px, py] = [cos * hx + sin * hy, -sin * hx + cos * hy];
    const grow = Math.sqrt(Math.max(1, (px / rx) ** 2 + (py / ry) ** 2));
    rx *= grow;
    ry *= grow;
    const under = (rx * py) ** 2 + (ry * px) ** 2;
    const k = (large === sweep ? -1 : 1) * Math.sqrt(Math.max(0, ((rx * ry) ** 2 - under) / under));
    const [qx, qy] = [(k * rx * py) / ry, (-k * ry * px) / rx];
    const [cx, cy] = [cos * qx - sin * qy + (x + nx) / 2, sin * qx + cos * qy + (y + ny) / 2];
    ellipse(s, ONE, cx, cy, rx, ry, turn, Math.atan2((py - qy) / ry, (px - qx) / rx), Math.atan2((-py - qy) / ry, (-px - qx) / rx), !sweep);
  }
  class Path2D {
    constructor(path) {
      this._shape = new Shape();
      this._matrix = ONE;
      if (path instanceof Path2D) this.addPath(path);
      else if (path !== undefined) parsePath(this, path);
    }
    addPath(path, transform) {
      const other = path._shape.mapped(matrixOf(transform));
      this._shape.data = this._shape.data.concat(other.data);
      this._shape.shared = false;
      this._shape.count += other.count;
    }
  }
  Object.assign(Path2D.prototype, pathMethods);

  // --------------------------------------------------------------- colors
  const colors = new Map();
  function colorOf(text) {
    if (!colors.has(text)) {
      if (colors.size > 5000) colors.clear();
      colors.set(text, F.color(text) ?? null);
    }
    return colors.get(text);
  }
  function showColor([r, g, b, a]) {
    if (a === 255) return "#" + [r, g, b].map((v) => v.toString(16).padStart(2, "0")).join("");
    let short = Math.round((a / 255) * 100) / 100;
    if (Math.round(short * 255) !== a) short = Math.round((a / 255) * 1000) / 1000;
    return `rgba(${r}, ${g}, ${b}, ${short})`;
  }
  class CanvasGradient {
    constructor(kind, points) {
      this._kind = kind;
      this._points = points;
      this._stops = [];
      this._version = 0;
    }
    addColorStop(offset, color) {
      if (!(offset >= 0 && offset <= 1)) throw fail("The offset must be from 0 to 1", "IndexSizeError");
      const rgba = colorOf(String(color));
      if (!rgba) throw fail(`"${color}" is not a color`, "SyntaxError");
      this._stops.push([Number(offset), ...rgba]);
      this._version++;
    }
    _command() {
      const stops = this._stops.map((s, i) => [s, i]).sort((a, b) => a[0][0] - b[0][0] || a[1] - b[1]);
      return [this._kind, ...this._points, stops.length, ...stops.flatMap(([s]) => s)];
    }
  }
  class CanvasPattern {
    constructor(picture, repetition) {
      this._picture = picture;
      this._repeat = [/^(repeat|repeat-x)?$/.test(repetition), /^(repeat|repeat-y)?$/.test(repetition)];
      this._m = ONE;
      this._version = 0;
    }
    setTransform(matrix) {
      this._m = matrixOf(matrix);
      this._version++;
    }
    _command() {
      return [4, this._picture.id, Number(this._repeat[0]), Number(this._repeat[1]), ...this._m];
    }
  }

  // ------------------------------------------------------------- pictures
  // The picture of a canvas, made when it is first drawn on.
  const boards = new WeakMap();
  const freed = new FinalizationRegistry((id) => F.discard(id));
  const handleOf = (id, width, height, owner) => {
    const picture = { id, width, height, foreign: false };
    freed.register(picture, id);
    return owner ? Object.assign(owner, picture) : picture;
  };
  const sideOf = (canvas, name) => {
    const n = canvas instanceof OffscreenCanvas ? canvas[name] : parseInt(canvas.getAttribute(name) ?? "", 10);
    return n >= 0 ? n : name === "width" ? 300 : 150;
  };
  const changed = new Set();
  class Board {
    constructor(canvas) {
      this.canvas = new WeakRef(canvas);
      this.context = null;
      this.picture = null;
      this.commands = [];
        this.size = 0;
      this.texts = [];
      this.sent = {};
      this.foreign = false;
      this.resize(canvas);
    }
    resize(canvas) {
      this.width = sideOf(canvas, "width");
      this.height = sideOf(canvas, "height");
      this.commands = [];
        this.size = 0;
      this.texts = [];
      this.sent = {};
      this.foreign = false;
      this.picture = null;
    }
    // The picture as it is now.
    flush() {
      if (!this.picture) this.picture = handleOf(F.makePicture(this.width, this.height), this.width, this.height);
      if (this.commands.length) {
        const [commands, texts] = [this.commands.flat(), this.texts];
        this.commands = [];
        this.size = 0;
        this.texts = [];
        this.sent = {};
        F.draw(this.picture.id, commands, texts);
      }
      return this.picture;
    }
    note() {
      if (!this.noted) {
        const canvas = this.canvas.deref();
        if (canvas?.nodeType) changed.add(canvas);
        this.noted = true;
      }
      if (this.size > 1e6) this.flush();
    }
  }
  const boardOf = (canvas) => {
    let board = boards.get(canvas);
    if (!board) boards.set(canvas, (board = new Board(canvas)));
    return board;
  };
  // The picture of anything that can be drawn, or null if there is none yet.
  function pictureOf(source) {
    if (source instanceof ImageBitmap) {
      if (!source._picture) throw fail("The image is closed", "InvalidStateError");
      return source._picture;
    }
    if (source?.localName === "img" || source?.localName === "image") {
      const state = images.get(source);
      if (state?.failed) throw fail("The image is broken", "InvalidStateError");
      return state?.picture ?? null;
    }
    if (source?.localName === "canvas" || source instanceof OffscreenCanvas) {
      const board = boardOf(source);
      if (board.kind?.startsWith("webgl")) {
        const made = F.glPaint(board.context._id);
        board.picture = made ? handleOf(...made) : null;
        return board.picture;
      }
      if (!board.width || !board.height) throw fail("The canvas is empty", "InvalidStateError");
      return Object.assign(board.flush(), { foreign: board.foreign });
    }
    if (source?.localName === "video") return null;
    throw new TypeError("The argument is not an image");
  }

  // -------------------------------------------------------------- context
  const BLENDS = "source-over source-in source-out source-atop destination-over destination-in destination-out destination-atop lighter copy xor multiply screen overlay darken lighten color-dodge color-burn hard-light soft-light difference exclusion hue saturation color luminosity".split(" ");
  const CAPS = ["butt", "round", "square"];
  const JOINS = ["miter", "round", "bevel"];
  const BASELINES = ["alphabetic", "top", "hanging", "middle", "bottom", "ideographic"];
  const FONT = /(^|\s)([\d.]+)(px|pt|pc|in|cm|mm|em|rem|ex|%)?(\/\S+)?\s+\S/i;
  const fresh = () => ({
    matrix: ONE, clips: [], fill: "#000000", stroke: "#000000", alpha: 1, blend: "source-over", width: 1, cap: "butt", join: "miter", miter: 10, dash: [], offset: 0,
    font: "10px sans-serif", align: "start", baseline: "alphabetic", direction: "ltr", smooth: true, quality: "low", shadowColor: "rgba(0, 0, 0, 0)", shadow: [0, 0, 0, 0], blur: 0, sx: 0, sy: 0, filter: "none",
    letterSpacing: "0px", wordSpacing: "0px", fontKerning: "auto", fontStretch: "normal", fontVariantCaps: "normal", textRendering: "auto",
  });
  const sizes = new Map();

  class CanvasRenderingContext2D {
    constructor(canvas, attributes) {
      Object.defineProperties(this, {
        canvas: { value: canvas, enumerable: true },
        _board: { value: boardOf(canvas) },
        _attributes: { value: { alpha: true, colorSpace: "srgb", desynchronized: false, willReadFrequently: false, ...attributes } },
        _s: { value: fresh(), writable: true },
        _saved: { value: [], writable: true },
        _shape: { value: new Shape(), writable: true },
      });
      if (!this._attributes.alpha) this._opaque();
    }
    _opaque() {
      this._emit([5, 0, 0, 0, 0, 255], [6, 0, 4, 0, 0, 0, 1, this._board.width, 0, 1, this._board.width, this._board.height, 1, 0, this._board.height]);
      this._board.sent = {};
    }
    get _matrix() { return this._s.matrix; }
    getContextAttributes() { return { ...this._attributes }; }
    isContextLost() { return false; }
    _emit(...commands) {
      // Parts stay as they are and are joined when they are drawn.
      const board = this._board;
      for (const command of commands) {
        board.size += command.length;
        board.commands.push(command);
      }
    }
    // Sends what changed since the last command.
    _sync(paint, shadow = true) {
      const s = this._s;
      const { sent } = this._board;
      if (sent.clips !== s.clips) {
        this._emit([4, s.clips.length], ...s.clips);
        sent.clips = s.clips;
      }
      if (sent.matrix !== s.matrix) this._emit([0, ...(sent.matrix = s.matrix)]);
      if ((sent.alpha ?? 1) !== s.alpha) this._emit([1, (sent.alpha = s.alpha)]);
      if ((sent.blend ?? "source-over") !== s.blend) this._emit([2, BLENDS.indexOf((sent.blend = s.blend))]);
      if (sent.shadow || (shadow && s.shadow[3])) {
        const cast = shadow && s.shadow[3] ? [...s.shadow, s.blur, s.sx, s.sy] : [0, 0, 0, 0, 0, 0, 0];
        if (sent.shadow !== cast.join()) {
          this._emit([3, ...cast]);
          sent.shadow = cast.join();
        }
      }
      if (typeof paint === "string") {
        if (sent.paint !== paint) {
          const rgba = colorOf(paint);
          this._emit([5, 0, rgba[0], rgba[1], rgba[2], rgba[3]]);
          sent.paint = paint;
        }
      } else if (paint !== undefined && (sent.paint !== paint || sent.version !== paint._version)) {
        this._emit([5, ...paint._command()]);
        sent.paint = paint;
        sent.version = paint._version;
      }
    }
    save() { this._saved.push({ ...this._s }); }
    restore() { if (this._saved.length) this._s = this._saved.pop(); }
    reset() {
      this._board.resize(this.canvas);
      this._reset();
      this._board.note();
    }
    _reset() {
      this._s = fresh();
      this._saved = [];
      this._shape = new Shape();
      if (!this._attributes.alpha) this._opaque();
    }
    _turn(m) { if (finite(...m)) this._s.matrix = times(this._s.matrix, m); }
    scale(x, y) { this._turn([+x, 0, 0, +y, 0, 0]); }
    rotate(t) { this._turn([Math.cos(t), Math.sin(t), -Math.sin(t), Math.cos(t), 0, 0]); }
    translate(x, y) { this._turn([1, 0, 0, 1, +x, +y]); }
    transform(...m) { this._turn(m.slice(0, 6).map(Number)); }
    setTransform(...m) {
      const next = m.length >= 6 ? m.slice(0, 6).map(Number) : matrixOf(m[0]);
      if (finite(...next)) this._s.matrix = next;
    }
    getTransform() { return new DOMMatrix(this._s.matrix); }
    resetTransform() { this._s.matrix = ONE; }

    beginPath() { this._shape = new Shape(); }
    // The path to use, in pixels of the canvas, and the rule.
    _path(args) {
      const path = args[0] instanceof Path2D ? args.shift() : null;
      return [path ? path._shape.mapped(this._s.matrix) : this._shape, args[0] === "evenodd" ? 1 : 0, path];
    }
    _fill(shape, rule) {
      if (!shape.count) return;
      this._sync(this._s.fill);
      this._mark(this._s.fill);
      shape.shared = true;
      this._emit([6, rule, shape.count], shape.data);
      this._board.note();
    }
    _mark(paint) { if (typeof paint === "object" && paint._picture?.foreign) this._board.foreign = true; }
    fill(...args) { this._fill(...this._path(args)); }
    clip(...args) {
      const [shape, rule] = this._path(args);
      this._s.clips = [...this._s.clips, [rule, shape.count, ...shape.data]];
    }
    // `shape` is in the coordinates of the page.
    _stroke(shape) {
      const s = this._s;
      if (!shape?.count) return;
      this._sync(s.stroke);
      this._mark(s.stroke);
      this._emit([7, s.width, CAPS.indexOf(s.cap), JOINS.indexOf(s.join), s.miter, s.offset, s.dash.length, ...s.dash, shape.count], shape.data);
      shape.shared = true;
      this._board.note();
    }
    stroke(path) {
      if (path instanceof Path2D) return this._stroke(path._shape);
      const { matrix } = this._s;
      if (matrix === ONE) return this._stroke(this._shape);
      const back = inverse(matrix);
      if (back) this._stroke(this._shape.mapped(back));
    }
    _rect(x, y, w, h, matrix) {
      const path = { _shape: new Shape(), _matrix: matrix };
      if (finite(+x, +y, +w, +h)) pathMethods.rect.call(path, +x, +y, +w, +h);
      return path._shape;
    }
    fillRect(x, y, w, h) { if (+w && +h) this._fill(this._rect(x, y, w, h, this._s.matrix), 0); }
    strokeRect(x, y, w, h) { if (+w || +h) this._stroke(this._rect(x, y, w, h, ONE)); }
    clearRect(x, y, w, h) {
      const board = this._board;
      const { matrix: m, clips } = this._s;
      const shape = this._rect(x, y, w, h, m);
      if (!shape.count) return;
      // Whatever was drawn before is gone, so it need not be drawn at all.
      if (!clips.length && !m[1] && !m[2]) {
        const [x0, x1] = [m[0] * x + m[4], m[0] * (+x + +w) + m[4]];
        const [y0, y1] = [m[3] * y + m[5], m[3] * (+y + +h) + m[5]];
        if (Math.min(x0, x1) <= 0 && Math.min(y0, y1) <= 0 && Math.max(x0, x1) >= board.width && Math.max(y0, y1) >= board.height) {
          board.commands = [];
          board.size = 0;
          board.texts = [];
          board.sent = {};
          board.foreign = false;
        }
      }
      this._sync();
      shape.shared = true;
      this._emit([10, shape.count], shape.data);
      if (!this._attributes.alpha) this._opaque();
      board.note();
    }

    _text(text, x, y, most, line) {
      const s = this._s;
      if (!finite(+x, +y) || (most !== undefined && !(most > 0))) return;
      this._sync(line ? s.stroke : s.fill);
      const { texts } = this._board;
      const at = texts.push(s.font, String(text).replace(/\s/g, " ")) - 2;
      const rtl = s.direction === "rtl";
      const align = { left: 0, center: 0.5, right: 1, start: rtl ? 1 : 0, end: rtl ? 0 : 1 }[s.align];
      this._emit([8, at, at + 1, +x, +y, align, BASELINES.indexOf(s.baseline), most ?? -1, line]);
      this._board.note();
    }
    fillText(text, x, y, most) { this._text(text, x, y, most, 0); }
    strokeText(text, x, y, most) { this._text(text, x, y, most, this._s.width); }
    measureText(text) {
      const s = this._s;
      const key = `${s.font}|${text}`;
      let size = sizes.get(key);
      if (!size) {
        if (sizes.size > 5000) sizes.clear();
        sizes.set(key, (size = F.paints() ? F.measure(s.font, String(text)) : [String(text).length * 5, 7, 2, 9, 2]));
      }
      const [width, above, below, ascent, descent] = size;
      const before = width * { left: 0, start: 0, center: 0.5, right: 1, end: 1 }[s.align];
      const down = { alphabetic: 0, top: ascent, hanging: ascent * 0.8, middle: (ascent - descent) / 2, bottom: -descent, ideographic: -descent }[s.baseline];
      return Object.assign(Object.create(TextMetrics.prototype), {
        width, actualBoundingBoxLeft: before, actualBoundingBoxRight: width - before, actualBoundingBoxAscent: above - down, actualBoundingBoxDescent: below + down,
        fontBoundingBoxAscent: ascent - down, fontBoundingBoxDescent: descent + down, emHeightAscent: ascent - down, emHeightDescent: descent + down, alphabeticBaseline: -down, hangingBaseline: ascent * 0.8 - down, ideographicBaseline: -descent - down,
      });
    }

    drawImage(source, ...args) {
      const picture = pictureOf(source);
      if (!picture) return;
      const { width, height } = picture;
      let [sx, sy, sw, sh, dx, dy, dw, dh] = [0, 0, width, height, 0, 0, width, height];
      args = args.map(Number);
      if (args.length >= 8) [sx, sy, sw, sh, dx, dy, dw, dh] = args;
      else if (args.length >= 4) [dx, dy, dw, dh] = args;
      else if (args.length >= 2) [dx, dy] = args;
      else throw new TypeError("drawImage needs a place to draw at");
      if (!finite(sx, sy, sw, sh, dx, dy, dw, dh) || !sw || !sh || !dw || !dh) return;
      // Only the part inside the image is drawn.
      if (sw < 0) [sx, sw] = [sx + sw, -sw];
      if (sh < 0) [sy, sh] = [sy + sh, -sh];
      const [kx, ky] = [dw / sw, dh / sh];
      const [x0, y0, x1, y1] = [Math.max(sx, 0), Math.max(sy, 0), Math.min(sx + sw, width), Math.min(sy + sh, height)];
      if (x0 >= x1 || y0 >= y1) return;
      if (picture.foreign) this._board.foreign = true;
      this._sync();
      this._emit([9, picture.id, x0, y0, x1 - x0, y1 - y0, dx + (x0 - sx) * kx, dy + (y0 - sy) * ky, (x1 - x0) * kx, (y1 - y0) * ky, Number(this._s.smooth)]);
      this._board.note();
      // The source may change before this is drawn.
      if (source.localName === "canvas" || source instanceof OffscreenCanvas) this._board.flush();
    }

    createLinearGradient(...p) { return new CanvasGradient(1, numbers(p, 4)); }
    createRadialGradient(...p) {
      const n = numbers(p, 6);
      if (n[2] < 0 || n[5] < 0) throw fail("The radius is negative", "IndexSizeError");
      return new CanvasGradient(2, n);
    }
    createConicGradient(start, x, y) { return new CanvasGradient(3, numbers([x, y, start], 3)); }
    createPattern(source, repetition) {
      if (!/^(repeat|repeat-x|repeat-y|no-repeat|)$/.test(repetition ?? "")) throw fail(`"${repetition}" is not a repetition`, "SyntaxError");
      const picture = pictureOf(source);
      return picture && new CanvasPattern(picture, repetition ?? "");
    }

    createImageData(width, height) {
      return typeof width === "object" ? new ImageData(width.width, width.height) : new ImageData(Math.abs(width), Math.abs(height));
    }
    getImageData(x, y, width, height) {
      const board = this._board;
      if (board.foreign) throw fail("The canvas has pixels of another site", "SecurityError");
      let [w, h] = [Math.trunc(width), Math.trunc(height)];
      [x, y] = [Math.trunc(x), Math.trunc(y)];
      if (!w || !h) throw fail("The size is zero", "IndexSizeError");
      if (w < 0) [x, w] = [x + w, -w];
      if (h < 0) [y, h] = [y + h, -h];
      if (w * h > 1 << 24) throw new RangeError("The size is too large");
      const pixels = F.read(board.flush().id, x, y, w, h) ?? new Uint8Array(w * h * 4);
      return new ImageData(new Uint8ClampedArray(pixels.buffer), w, h);
    }
    putImageData(image, x, y, dx = 0, dy = 0, dw = image.width, dh = image.height) {
      if (!(image instanceof ImageData)) throw new TypeError("The argument is not an ImageData");
      [x, y] = [Math.trunc(x), Math.trunc(y)];
      const [x0, y0] = [Math.max(0, Math.min(dx, dx + dw)), Math.max(0, Math.min(dy, dy + dh))];
      const [x1, y1] = [Math.min(image.width, Math.max(dx, dx + dw)), Math.min(image.height, Math.max(dy, dy + dh))];
      if (x0 >= x1 || y0 >= y1) return;
      let bytes = new Uint8Array(image.data.buffer, image.data.byteOffset, image.data.byteLength);
      const w = x1 - x0;
      if (w !== image.width || y1 - y0 !== image.height) {
        const part = new Uint8Array(w * (y1 - y0) * 4);
        for (let row = y0; row < y1; row++) part.set(bytes.subarray((row * image.width + x0) * 4, (row * image.width + x1) * 4), (row - y0) * w * 4);
        bytes = part;
      }
      F.write(this._board.flush().id, x + x0, y + y0, w, latin1(bytes));
      this._board.note();
    }

    getLineDash() { return [...this._s.dash]; }
    setLineDash(dash) {
      const list = [...dash].map(Number);
      if (list.every((v) => v >= 0 && v < Infinity)) this._s.dash = list.length % 2 ? [...list, ...list] : list;
    }
    isPointInPath(...args) {
      const [shape] = this._path(args);
      const [x, y, rule] = args;
      let winding = 0;
      for (const line of shape.lines()) {
        for (let i = 0; i < line.length; i++) {
          const [[x0, y0], [x1, y1]] = [line[i], line[(i + 1) % line.length]];
          if (y0 <= y === y1 <= y) continue;
          const side = (x1 - x0) * (y - y0) - (x - x0) * (y1 - y0);
          if (y1 > y0 ? side > 0 : side < 0) winding += y1 > y0 ? 1 : -1;
        }
      }
      return rule === "evenodd" ? winding % 2 !== 0 : winding !== 0;
    }
    isPointInStroke(...args) {
      const [shape] = this._path(args);
      const [x, y] = args;
      const m = this._s.matrix;
      const reach = (this._s.width / 2) * Math.sqrt(Math.abs(m[0] * m[3] - m[1] * m[2]));
      return shape.lines().some((line) =>
        line.some(([x1, y1], i) => {
          if (!i) return false;
          const [x0, y0] = line[i - 1];
          const [dx, dy] = [x1 - x0, y1 - y0];
          const t = Math.max(0, Math.min(1, ((x - x0) * dx + (y - y0) * dy) / (dx * dx + dy * dy || 1)));
          return Math.hypot(x - x0 - t * dx, y - y0 - t * dy) <= reach;
        }),
      );
    }
    drawFocusIfNeeded() {}
    scrollPathIntoView() {}
  }
  Object.assign(CanvasRenderingContext2D.prototype, pathMethods);
  const numbers = (values, count) => {
    const list = values.slice(0, count).map(Number);
    if (list.length < count || !finite(...list)) throw new TypeError("The arguments are not finite numbers");
    return list;
  };
  // Properties keep their value when given something that is not valid.
  const property = (name, key, check) =>
    Object.defineProperty(CanvasRenderingContext2D.prototype, name, {
      get() { return this._s[key]; },
      set(value) {
        const next = check(value);
        if (next !== undefined) this._s[key] = next;
      },
      configurable: true,
      enumerable: true,
    });
  const oneOf = (list) => (v) => (list.includes(v) ? v : undefined);
  const above = (least, open) => (v) => (((v = Number(v)), Number.isFinite(v) && (open ? v > least : v >= least)) ? v : undefined);
  let [lastText, lastShown] = ["", undefined];
  const paint = (v) => {
    if (v === lastText) return lastShown;
    if (typeof v === "object" && (v instanceof CanvasGradient || v instanceof CanvasPattern)) return v;
    const rgba = colorOf(String(v));
    const shown = rgba ? (rgba.shown ??= showColor(rgba)) : undefined;
    if (typeof v === "string") [lastText, lastShown] = [v, shown];
    return shown;
  };
  property("fillStyle", "fill", paint);
  property("strokeStyle", "stroke", paint);
  property("globalAlpha", "alpha", (v) => (v >= 0 && v <= 1 ? Number(v) : undefined));
  property("globalCompositeOperation", "blend", oneOf(BLENDS));
  property("lineWidth", "width", above(0, true));
  property("lineCap", "cap", oneOf(CAPS));
  property("lineJoin", "join", oneOf(JOINS));
  property("miterLimit", "miter", above(0, true));
  property("lineDashOffset", "offset", above(-Infinity));
  property("font", "font", (v) => (FONT.test(String(v)) ? String(v).trim().replace(/\s+/g, " ") : undefined));
  property("textAlign", "align", oneOf(["start", "end", "left", "right", "center"]));
  property("textBaseline", "baseline", oneOf(BASELINES));
  property("direction", "direction", (v) => (v === "inherit" ? "ltr" : oneOf(["ltr", "rtl"])(v)));
  property("imageSmoothingEnabled", "smooth", Boolean);
  property("imageSmoothingQuality", "quality", oneOf(["low", "medium", "high"]));
  property("shadowBlur", "blur", above(0));
  property("shadowOffsetX", "sx", above(-Infinity));
  property("shadowOffsetY", "sy", above(-Infinity));
  for (const k of ["filter", "letterSpacing", "wordSpacing", "fontKerning", "fontStretch", "fontVariantCaps", "textRendering"]) property(k, k, String);
  Object.defineProperty(CanvasRenderingContext2D.prototype, "shadowColor", {
    get() { return this._s.shadowColor; },
    set(value) {
      const rgba = colorOf(String(value));
      if (rgba) Object.assign(this._s, { shadow: rgba, shadowColor: showColor(rgba) });
    },
    configurable: true,
    enumerable: true,
  });
  class OffscreenCanvasRenderingContext2D extends CanvasRenderingContext2D {}
  class TextMetrics {}

  class ImageData {
    constructor(first, second, third) {
      let [width, height, data] = [first, second, null];
      if (typeof first === "object") {
        data = first;
        width = second;
        height = third ?? data.length / 4 / width;
        if (data.length !== width * height * 4 || !data.length) throw fail("The size does not fit the pixels", "IndexSizeError");
      }
      if (!(width > 0 && height > 0)) throw fail("The size is zero", "IndexSizeError");
      [width, height] = [Math.trunc(width), Math.trunc(height)];
      if (width * height > 1 << 26) throw new RangeError("The size is too large");
      Object.assign(this, { width, height, colorSpace: "srgb", data: data ?? new Uint8ClampedArray(width * height * 4) });
    }
  }
  class ImageBitmap {
    get width() { return this._picture?.width ?? 0; }
    get height() { return this._picture?.height ?? 0; }
    close() { this._picture = null; }
  }
  const bitmap = (picture) => {
    const made = Object.create(ImageBitmap.prototype);
    Object.defineProperty(made, "_picture", { value: picture, writable: true });
    return made;
  };
  const decode = (bytes) => {
    const made = F.decodeImage(latin1(bytes));
    if (!made) throw fail("The image cannot be decoded", "InvalidStateError");
    return handleOf(...made);
  };
  async function createImageBitmap(source, ...args) {
    const options = typeof args.at(-1) === "object" ? args.pop() : {};
    let picture;
    if (source instanceof (chunk("webapis").Blob)) picture = decode(chunk("webapis").toBytes(source));
    else if (source instanceof ImageData) {
      picture = handleOf(F.makePicture(source.width, source.height), source.width, source.height);
      F.write(picture.id, 0, 0, source.width, latin1(new Uint8Array(source.data.buffer, source.data.byteOffset, source.data.byteLength)));
    } else picture = pictureOf(source);
    if (!picture) throw fail("The image has not loaded", "InvalidStateError");
    const [x = 0, y = 0, w = picture.width, h = picture.height] = args;
    const [width, height] = [options.resizeWidth ?? Math.abs(w), options.resizeHeight ?? Math.abs(h)];
    // A copy, as the source may change.
    const canvas = new OffscreenCanvas(width, height);
    const context = canvas.getContext("2d");
    if (options.imageOrientation === "flipY") context.setTransform(1, 0, 0, -1, 0, height);
    context.drawImage(bitmap(picture), x, y, w, h, 0, 0, width, height);
    return bitmap(Object.assign(boardOf(canvas).flush(), { foreign: picture.foreign }));
  }

  // ------------------------------------------------------------- canvases
  function getContext(canvas, type, attributes) {
    const board = boardOf(canvas);
    const kind = { "2d": "2d", webgl: "webgl", "experimental-webgl": "webgl", webgl2: "webgl2", bitmaprenderer: "bitmaprenderer" }[type];
    if (!kind || (board.kind && board.kind !== kind)) return null;
    if (!board.context) {
      if (kind === "2d") board.context = new (canvas instanceof OffscreenCanvas ? OffscreenCanvasRenderingContext2D : CanvasRenderingContext2D)(canvas, attributes);
      else if (kind === "bitmaprenderer") {
        board.context = {
          canvas,
          transferFromImageBitmap(image) {
            board.picture = image ? pictureOf(image) : null;
            image?.close();
            board.note();
          },
        };
      } else {
        board.context = chunk("webgl").webgl(canvas, kind === "webgl2" ? 2 : 1, attributes ?? {});
        if (board.context && canvas.nodeType) worlds.add(canvas);
      }
      if (board.context) board.kind = kind;
    }
    return board.context;
  }
  function resized(canvas) {
    const board = boards.get(canvas);
    if (!board) return;
    board.resize(canvas);
    board.context?._reset?.();
    board.note();
  }
  function encode(canvas, type, quality) {
    const [width, height] = [sideOf(canvas, "width"), sideOf(canvas, "height")];
    if (!width || !height) return null;
    const picture = pictureOf(canvas);
    if (picture.foreign || boardOf(canvas).foreign) throw fail("The canvas has pixels of another site", "SecurityError");
    return F.encodeImage(picture.id, String(type ?? "image/png").toLowerCase(), typeof quality === "number" ? quality : -1);
  }
  function toDataURL(canvas, type, quality) {
    const made = encode(canvas, type, quality);
    return made ? chunk("data").dataUrl(made[0], made[1]) : "data:,";
  }
  const blobOf = (made) => made && new (chunk("webapis").Blob)([made[1]], { type: made[0] });
  function toBlob(canvas, done, type, quality) {
    const blob = blobOf(encode(canvas, type, quality));
    addTimer(() => done(blob), 0, [], false);
  }
  class OffscreenCanvas extends EventTarget {
    constructor(width, height) {
      super();
      for (const [k, start] of [["width", width], ["height", height]]) {
        let now = Math.max(0, Math.trunc(start) || 0);
        Object.defineProperty(this, k, {
          get: () => now,
          set: (v) => {
            now = Math.max(0, Math.trunc(v) || 0);
            resized(this);
          },
          enumerable: true,
        });
      }
    }
    getContext(type, attributes) { return getContext(this, type, attributes); }
    async convertToBlob({ type, quality } = {}) { return blobOf(encode(this, type, quality)); }
    transferToImageBitmap() {
      const board = boardOf(this);
      const picture = Object.assign(pictureOf(this), { foreign: board.foreign });
      board.resize(this);
      return bitmap(picture);
    }
  }

  // --------------------------------------------------------------- images
  // `{ url, picture, done, failed }` by element.
  const images = new WeakMap();
  // What to do when an image arrives, by request.
  const waiting = new Map();
  function pictured(id, made) {
    const done = waiting.get(id);
    waiting.delete(id);
    done?.(made);
  }
  const sourceOf = (img) => {
    const src = img.getAttribute("src") || (img.getAttribute("srcset") ?? "").trim().split(/[\s,]/)[0];
    return src ? (F.resolve(src, null) ?? src) : "";
  };
  function loadImage(img) {
    const url = sourceOf(img);
    let state = images.get(img);
    if (state?.url === url) return state;
    state = { url, picture: null, done: !url, failed: false, waiting: [] };
    images.set(img, state);
    if (!url) return state;
    const finish = (picture) => {
      if (images.get(img) !== state) return;
      Object.assign(state, { picture, done: true, failed: !picture });
      img.dispatchEvent(new Event(picture ? "load" : "error"));
      state.waiting.forEach((tell) => tell());
    };
    if (/^blob:/i.test(url)) {
      const blob = chunk("data").blobAt(url);
      addTimer(() => {
        const made = blob && F.decodeImage(latin1(chunk("webapis").toBytes(blob)));
        finish(made ? handleOf(...made) : null);
      }, 0, [], false);
      return state;
    }
    const cors = img.hasAttribute("crossorigin");
    waiting.set(F.loadImage(url), (made) => {
      const picture = made ? handleOf(...made) : null;
      if (picture && !cors && !/^data:/i.test(url)) picture.foreign = new URL(url).origin !== window.origin;
      finish(picture);
    });
    return state;
  }
  // Loads the image of an element a script holds, if anyone will hear of it.
  const due = new Set();
  function consider(img) {
    if (!due.size) {
      queueMicrotask(() => {
        const list = [...due];
        due.clear();
        const near = (img) => !img.isConnected || img.getAttribute("loading") !== "lazy" || img.getBoundingClientRect().top < window.innerHeight + 1250;
        // Without a listener nobody notices, except by asking for its size.
        const heard = list.filter((img) => I.listens(img, "load") || I.listens(img, "error"));
        for (const img of heard) if (near(img)) loadImage(img);
      });
    }
    due.add(img);
  }
  async function decodeImage(img) {
    const state = loadImage(img);
    if (!state.done) await new Promise((tell) => state.waiting.push(tell));
    if (state.failed || !state.url) throw fail("The image cannot be decoded", "EncodingError");
  }

  // Lets screenshots show what is on the canvases of the page.
  const worlds = new Set();
  function show() {
    for (const canvas of worlds) changed.add(canvas);
    for (const canvas of changed) {
      if (!canvas.isConnected) continue;
      changed.delete(canvas);
      const board = boardOf(canvas);
      board.noted = false;
      const picture = board.width && board.height ? pictureOf(canvas) : null;
      if (picture) F.showPicture(canvas.__h, picture.id);
    }
  }

  // What WebGL uploads.
  function pixelsOf(source) {
    const picture = pictureOf(source);
    if (!picture) return null;
    if (picture.foreign) throw fail("The image is of another site", "SecurityError");
    const { width, height } = picture;
    const data = F.read(picture.id, 0, 0, width, height);
    return data && { width, height, data };
  }
  // A canvas drawn on from elsewhere shows what the other one has.
  function offscreen(canvas) {
    const board = boardOf(canvas);
    if (board.kind) throw fail("The canvas has a context", "InvalidStateError");
    board.kind = "offscreen";
    const other = new OffscreenCanvas(board.width, board.height);
    boards.set(other, board);
    board.canvas = new WeakRef(canvas);
    board.kind = null;
    return other;
  }

  I.provide("canvas", {
    pixelsOf, pictured, offscreen, getContext, resized, toDataURL, toBlob, sideOf, show, boardOf, pictureOf, loadImage, consider, decodeImage, createImageBitmap,
    CanvasRenderingContext2D, OffscreenCanvasRenderingContext2D, CanvasGradient, CanvasPattern, Path2D, TextMetrics, ImageData, ImageBitmap, OffscreenCanvas, DOMMatrix, DOMMatrixReadOnly: DOMMatrix, DOMPoint, DOMPointReadOnly: DOMPoint,
  });
});
