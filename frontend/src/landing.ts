// Landing page: one rooster head on a fixed canvas, driven by scroll. It
// starts inside the pupil, pulls back to the whole head, then follows the
// sections down the page.

import { initBench } from "./bench";
import { initLive } from "./live";
import { initSound, play, type Cue } from "./sound";

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const clamp = (x: number, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const mix = (a: number, b: number, t: number) => a + (b - a) * t;
/** Eased 0..1 progress of `x` through [a, b]. */
const ease = (x: number, a: number, b: number) => {
  const t = clamp((x - a) / (b - a));
  return t * t * (3 - 2 * t);
};

// Measurements of chicken-head.webp, as fractions of its width and height.
const EYE = { x: 0.4645, y: 0.498, r: 0.0165 };
const ASPECT = 980 / 900;
/** Where the exploded view cuts the head: comb, face, wattle. */
const CUTS = [0, 0.385, 0.625, 1];

const canvas = $<HTMLCanvasElement>("stage");
const ctx = canvas.getContext("2d")!;
const head = new Image();

/** What comes out of the head in "How it works", and when (section progress). */
const guests = [
  { src: "/rust-logo.svg", up: 0.08, down: 0.27, scale: 1, spin: -2.4 },
  { src: "/js-logo.svg", up: 0.38, down: 0.6, scale: 0.68, spin: -0.9 },
  { src: "/brain.webp", up: 0.71, down: 0.86, scale: 0.84, spin: 0.35 },
].map((g) => ({ ...g, img: new Image() }));
const hello = $("hello");
const split = $("split");
const chevron = $("chevron");
const wheel = $("wheel");
const items = [...wheel.querySelectorAll("li")];
const cmdText = $("cmd-text");
const cmdLabel = $("cmd-label");
const copy = $<HTMLButtonElement>("copy");
const steps = [...document.querySelectorAll<HTMLElement>(".step")];
const dots = [...$("dots").children];
const sections = { hero: $("top"), what: $("what"), how: $("how"), live: $("live"), why: $("why"), get: $("get") };
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const touch = matchMedia("(pointer: coarse)");

let vw = 0;
let vh = 0;
let dpr = 1;
let row = 0;
/** Where each section is; measured on layout changes, not on every frame. */
const place = {} as Record<keyof typeof sections, { top: number; height: number }>;

function resize() {
  for (const name of Object.keys(sections) as (keyof typeof sections)[]) {
    place[name] = { top: sections[name].offsetTop, height: sections[name].offsetHeight };
  }
  row = items[0].offsetHeight;
  // The canvas is 100vh, which stays put while a phone's address bar slides
  // away. innerHeight does not, and following it makes the head jump.
  const [w, h, ratio] = [canvas.clientWidth, canvas.clientHeight, Math.min(devicePixelRatio, 2)];
  if (w !== vw || h !== vh || ratio !== dpr) {
    [vw, vh, dpr] = [w, h, ratio];
    canvas.width = Math.round(vw * dpr);
    canvas.height = Math.round(vh * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  }
  request();
}

/** Half-size copy of the head: quicker to draw, and cleaner when small. */
let smallHead: HTMLCanvasElement | undefined;
function shrinkHead() {
  const copy = document.createElement("canvas");
  copy.width = head.naturalWidth / 2;
  copy.height = head.naturalHeight / 2;
  const c = copy.getContext("2d")!;
  c.imageSmoothingQuality = "high";
  c.drawImage(head, 0, 0, copy.width, copy.height);
  smallHead = copy;
}

/**
 * Draws the head `w` px wide with its anchor point (fractions) at x, y.
 * `gap` pulls the slices apart; `pop` lifts the comb like a lid and raises
 * `guest` out of the skull, `lift` being how far (fraction of `w`).
 */
function drawHead(
  x: number, y: number, w: number, ax: number, ay: number,
  turn: number, tilt: number, gap: number, pop: number, lift: number, guest: (typeof guests)[number],
) {
  const h = w * ASPECT;
  const small = smallHead && w * dpr <= smallHead.width ? smallHead : undefined;
  const pic = small ?? head;
  const pw = small?.width ?? head.naturalWidth;
  const ph = small?.height ?? head.naturalHeight;
  if (!gap && !pop && !turn && !tilt) {
    // In one piece and facing us: draw only the part on screen. Inside the
    // pupil the whole head would be some 30,000 px wide.
    const [left, top] = [x - ax * w, y - ay * h];
    const [x0, x1] = [Math.max(0, left), Math.min(vw, left + w)];
    const [y0, y1] = [Math.max(0, top), Math.min(vh, top + h)];
    if (x1 <= x0 || y1 <= y0) return;
    const [kx, ky] = [pw / w, ph / h];
    ctx.drawImage(pic, (x0 - left) * kx, (y0 - top) * ky, (x1 - x0) * kx, (y1 - y0) * ky, x0, y0, x1 - x0, y1 - y0);
    return;
  }
  ctx.save();
  ctx.translate(x, y);
  ctx.rotate(tilt);
  ctx.scale(Math.cos(turn), 1);
  for (let i = 0; i < 3; i++) {
    const [a, b] = [CUTS[i], CUTS[i + 1]];
    const shift = i - 1;
    // Between the comb and the face, so it comes up from behind the brow.
    if (i === 1 && pop > 0 && guest.img.naturalWidth) {
      const room = (0.2 * gap + lift * pop) * w;
      const size = mix(0.14, 0.23 + lift, pop) * w * guest.scale;
      ctx.save();
      ctx.translate(-0.05 * w, mix((0.5 - ay) * h, (CUTS[1] - ay) * h - room * 0.52, pop));
      ctx.rotate((1 - pop) * guest.spin);
      ctx.drawImage(guest.img, -size / 2, -size / 2, size, size);
      ctx.restore();
    }
    ctx.save();
    ctx.translate(shift * gap * w * -0.12, shift * gap * w * 0.2 - (i === 0 ? pop * lift * w : 0));
    ctx.rotate(shift * gap * -0.1);
    // Overlap the slices by a hair while closed so no seam shows.
    const over = gap > 0.001 || i === 2 ? 0 : 1 / ph;
    ctx.drawImage(
      pic,
      0, a * ph, pw, (b - a + over) * ph,
      -ax * w, (a - ay) * h, w, (b - a + over) * h,
    );
    ctx.restore();
  }
  ctx.restore();
}

/** Puts a feature's command in the bar, with the program and strings coloured. */
function showCommand(item: HTMLElement) {
  const text = item.dataset.cmd ?? "";
  if (cmdText.textContent === text) return;
  cmdText.replaceChildren(
    ...text.split(/(^\S+|'[^']*'|https?:\S+)/).filter(Boolean).map((part, i) => {
      const el = document.createElement(i === 0 ? "b" : /^['h]/.test(part) ? "em" : "span");
      el.textContent = part;
      return el;
    }),
  );
  cmdLabel.textContent = item.textContent;
  setCopied(false);
}

let copiedTimer = 0;
function setCopied(done: boolean) {
  clearTimeout(copiedTimer);
  copy.dataset.done = String(done);
  copy.lastElementChild!.textContent = done ? "Copied" : "Copy";
  if (done) copiedTimer = setTimeout(() => setCopied(false), 1800);
}

copy.addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(cmdText.textContent ?? "");
    setCopied(true);
    play("cluck");
  } catch {
    getSelection()?.selectAllChildren(cmdText); // no clipboard access: select it instead
  }
});

/** Scroll moments that make a noise: forwards, and for some also backwards. */
const CUES: [section: keyof typeof sections, at: number, down: Cue, up?: Cue][] = [
  ["hero", 0.05, "cluck"], // out of the pupil
  ["hero", 0.46, "crow"], // the whole head
  ["hero", 0.76, "bukbuk"], // "All of the brains… None of the body."
  ["how", 0.03, "squawk"], // the head splits
  ["how", 0.12, "gearUp", "gearDown"], // the Rust logo pops out…
  ["how", 0.3, "gearDown", "gearUp"], // …and ducks back in
  ["how", 0.42, "hatch", "tuck"], // JavaScript
  ["how", 0.63, "tuck", "hatch"],
  ["how", 0.75, "hatch", "tuck"], // the brain
  ["how", 0.89, "tuck", "hatch"],
  ["how", 0.96, "bukbuk"], // the head closes
];
let heardY = -1;
let heardItem = 0;

/** Plays the cue the page just scrolled past, if any. */
function listen(y: number, item: number) {
  const from = heardY;
  const next = item !== heardItem;
  heardY = y;
  heardItem = item;
  // Say nothing on load, or when jumping far rather than scrolling.
  if (from < 0 || from === y || Math.abs(y - from) > vh * 1.5) return;
  const passed = (at: number) => (from < at && at <= y ? 1 : y < at && at <= from ? -1 : 0);
  let cue: Cue | undefined = next ? "cluck" : undefined;
  for (const [name, at, down, up] of CUES) {
    const { top, height } = place[name];
    const dir = passed(top + at * (height - vh));
    if (dir) cue = (dir > 0 ? down : up) ?? cue;
  }
  if (passed(place.live.top - vh * 0.5) > 0) cue = "hatch";
  if (passed(place.why.top - vh * 0.5) > 0) cue = "flutter";
  if (passed(place.get.top - vh * 0.5) > 0) cue = "cackle"; // laid an egg
  if (cue) play(cue);
}

/** The scroll position the page shows, and when it was last moved. */
let shown = -1;
let shownAt = 0;

/**
 * Glides `shown` towards the real scroll position. Fingers move a page in
 * uneven steps, unlike a wheel or trackpad, which browsers smooth already.
 */
function glide(now: number) {
  const left = scrollY - shown;
  const jump = shown < 0 || Math.abs(left) > vh * 1.5;
  if (jump || !touch.matches || calm.matches || Math.abs(left) < 0.5) {
    shown = scrollY;
  } else {
    // By time, not by frame, so 60 and 120 Hz screens feel the same.
    shown += left * (1 - Math.exp(-clamp(now - shownAt, 8, 50) / 50));
    request();
  }
  shownAt = now;
  return shown;
}

function frame(now: number) {
  queued = false;
  const y = glide(now);
  const small = vw <= 760;
  const portrait = Math.min(vw, vh);

  // --- hero: pupil → whole head → small, between the two lines of text
  const hp = clamp(y / (place.hero.height - vh));
  const inside = (Math.hypot(vw, vh) / 2 / EYE.r) * 1.08; // pupil covers the screen
  const full = Math.min(vh * 0.98, vw * 1.05);
  const rest = portrait * (small ? 0.62 : 0.44);
  const out = ease(hp, 0.02, 0.56);
  let w = Math.exp(mix(Math.log(inside), Math.log(full), out));
  w = mix(w, rest, ease(hp, 0.6, 0.8));
  // Keep the eye centred while close up, then settle on the head's middle.
  const centre = ease(hp, 0.36, 0.58);
  const ax = mix(EYE.x, 0.5, centre);
  const ay = mix(EYE.y, 0.5, centre);

  // --- later sections: move aside, come back, explode, leave
  const toWhat = ease(y, place.what.top - vh * 0.9, place.what.top);
  const toHow = ease(y, place.how.top - vh * 0.9, place.how.top);
  const side = toWhat * (1 - toHow);
  const howP = clamp((y - place.how.top) / (place.how.height - vh));
  const whatP = clamp((y - place.what.top) / (place.what.height - vh));
  w = mix(w, small ? vw * 0.6 : Math.min(vh * 0.52, vw * 0.36), side);
  let x = mix(vw / 2, small ? vw / 2 : Math.min(vw * 0.72, vw / 2 + 300), side);
  let cy = mix(vh / 2, small ? vh * 0.33 : vh * 0.46, side);
  const gap = ease(howP, 0.03, 0.2) * (1 - ease(howP, 0.86, 0.99));
  // Each step has something rise out of the head, then duck back in.
  const guest = guests[howP < 0.36 ? 0 : howP < 0.69 ? 1 : 2];
  const pop = ease(howP, guest.up, guest.up + 0.09) * (1 - ease(howP, guest.down, guest.down + 0.07));
  const lift = small ? 0.16 : 0.24;
  cy += pop * lift * w * (small ? 0.8 : 0.4);

  // Gentle, chicken-like head movements.
  const loose = ease(hp, 0.6, 0.8);
  const bob = calm.matches ? 0 : loose;
  const turn = bob * (0.5 * Math.sin(hp * 16) * (1 - toWhat) + 0.28 * Math.sin(howP * 9) * toHow);
  const peck = Math.sin(whatP * items.length * Math.PI * 2);
  const tilt = bob * (0.1 * Math.sin(hp * 22) * (1 - toWhat) - 0.07 * peck * side);

  ctx.clearRect(0, 0, vw, vh);
  if (head.naturalWidth && y < place.live.top) {
    drawHead(x, cy, w, ax, ay, turn, tilt, gap, pop, lift, guest);
    // The photo's pupil is only a few pixels wide, so paint a clean one over
    // it while we are close.
    const close = 1 - ease(hp, 0.3, 0.42);
    if (close > 0) {
      const r = w * EYE.r;
      const g = ctx.createRadialGradient(x, cy, 0, x, cy, r * 1.12);
      g.addColorStop(0, "#1d1210");
      g.addColorStop(0.55, "#0d0807");
      g.addColorStop(0.88, "#070404");
      g.addColorStop(1, "#07040400");
      ctx.globalAlpha = close;
      ctx.fillStyle = g;
      ctx.fillRect(x - r * 1.2, cy - r * 1.2, r * 2.4, r * 2.4);
      ctx.globalAlpha = 1;
    }
  }

  // The greeting shrinks with the pupil it is written in.
  const shrink = Math.min(1, w / inside);
  const visible = head.naturalWidth ? clamp((shrink - 0.12) / 0.4) : 1;
  hello.style.transform = `scale(${Math.max(shrink, 0.001)})`;
  hello.style.opacity = String(visible);
  hello.style.visibility = visible ? "visible" : "hidden";
  chevron.style.opacity = String(1 - ease(hp, 0, 0.06));
  split.style.opacity = String(ease(hp, 0.74, 0.84));

  // --- what: a wheel of features beside the head
  // Rest on each feature for a moment instead of gliding past it.
  const raw = clamp((whatP - 0.06) / 0.88) * (items.length - 1);
  const pos = Math.floor(raw) + ease(raw % 1, 0.25, 0.75);
  wheel.style.transform = `translateY(${-pos * row}px)`;
  items.forEach((li, i) => {
    const d = Math.abs(i - pos);
    li.style.opacity = String(clamp(1.06 - d * (small ? 0.62 : 0.44)));
    li.style.transform = `scale(${1 - Math.min(d, 1) * 0.2})`;
  });
  listen(y, Math.round(pos));
  showCommand(items[Math.round(pos)]);

  // --- how: three captions around the exploded head
  const at = howP * 3;
  steps.forEach((el, i) => {
    const show = (i === 0 ? 1 : ease(at, i - 0.08, i + 0.12)) * (i === 2 ? 1 : 1 - ease(at, i + 0.8, i + 0.96));
    el.style.opacity = String(show);
    el.style.visibility = show ? "visible" : "hidden";
  });
  dots.forEach((dot, i) => dot.classList.toggle("on", i === Math.min(2, Math.floor(at))));
}

let queued = false;
function request() {
  if (queued) return;
  queued = true;
  requestAnimationFrame(frame);
}

initBench($("bench"));

const live = initLive($<HTMLFormElement>("live-window"), { interval: () => 1000, duration: 60_000 });
$("live-try").addEventListener("click", (event) => {
  const url = (event.target as HTMLElement).dataset.url;
  if (url) void live.start(url);
});
// Never keeps running, and using up the visitor's time, out of sight.
new IntersectionObserver(([entry]) => {
  if (!entry.isIntersecting) live.stop();
}).observe($("live-window"));

// Star count for the GitHub button; the button works without it.
fetch("https://api.github.com/repos/ikwerre-dev/headless-chicken")
  .then((r) => (r.ok ? r.json() : null))
  .then((repo: { stargazers_count?: number } | null) => {
    if (!repo?.stargazers_count) return;
    const stars = $("stars");
    stars.textContent = `★ ${repo.stargazers_count.toLocaleString("en")}`;
    stars.hidden = false;
  })
  .catch(() => {});

initSound($<HTMLButtonElement>("sound"));
addEventListener("scroll", request, { passive: true });
addEventListener("resize", resize);
new ResizeObserver(resize).observe(document.body);
head.addEventListener("load", () => {
  shrinkHead();
  request();
});
head.src = "/chicken-head.webp";
for (const { img, src } of guests) {
  img.addEventListener("load", request);
  img.src = src;
}
resize();
