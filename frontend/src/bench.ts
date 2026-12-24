// The benchmark section: pick what was measured, see time and memory.
// Numbers are copied from bench/RESULTS.md; update them together.

import { play } from "./sound";

const NAMES = ["Headless Chicken", "Lightpanda", "Chromium"];

interface Run {
  name: string;
  what: string;
  rows?: string[];
  /** Milliseconds, then peak megabytes, in the order of `rows`. */
  time: (number | null)[];
  memory?: (number | null)[];
  note?: string;
}

const TESTS: { name: string; runs: Run[] }[] = [
  {
    name: "Static pages",
    runs: [
      { name: "One page", what: "Launch, load one server-rendered page, extract, exit.", time: [5.5, 17.5, 149.1], memory: [6.7, 23.5, 324.8] },
      { name: "500 pages", what: "Load and extract 500 server-rendered pages, including launch.", time: [72.7, 245.1, 2315.2], memory: [48.1, 403.4, 4866.8] },
    ],
  },
  {
    name: "JavaScript pages",
    runs: [
      { name: "One page", what: "Launch, load one page built by a script, extract, exit.", time: [8.6, 17.6, 144.6], memory: [9.5, 25.6, 324.5] },
      { name: "500 pages", what: "Load and extract 500 pages built by a script, including launch.", time: [113.5, 201.0, 1789.7], memory: [67.1, 412.8, 4074.2] },
    ],
  },
  {
    name: "Screenshots",
    runs: [
      { name: "Viewport", what: "Launch, load, render 1280×800, write a PNG, exit.", time: [23.5, null, 217.9], memory: [34.6, null, 370.1], note: "Lightpanda has no viewport mode." },
      { name: "Full page", what: "Launch, load, render the whole page, write a PNG, exit.", time: [50.4, 174.0, 405.8], memory: [41.9, 30.3, 497.3], note: "Lightpanda skips most CSS painting, so it does less work here." },
    ],
  },
  {
    name: "Repeat visits",
    runs: [
      { name: "One page", what: "Open an unchanged JavaScript page again through headless-chicken serve.", rows: ["Repeat visit", "First visit"], time: [1.8, 8.6] },
      { name: "500 pages", what: "Open 500 unchanged JavaScript pages again through headless-chicken serve.", rows: ["Repeat visit", "First visit"], time: [31.2, 123.4] },
      { name: "Screenshot", what: "Take the same full-page screenshot again through headless-chicken serve.", rows: ["Repeat visit", "First visit"], time: [4.6, 34.5] },
    ],
  },
];

const number = (n: number) => n.toLocaleString("en", { maximumFractionDigits: n < 100 ? 1 : 0 });
const ms = (n: number) => `${number(n)} ms`;
const mb = (n: number) => (n >= 1000 ? `${number(n / 1000)} GB` : `${number(n)} MB`);
const times = (r: number) => `${r.toLocaleString("en", { maximumFractionDigits: r < 10 ? 1 : 0 })}×`;

function el(tag: string, className = "", text = "") {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.textContent = text;
  return node;
}

/** One bar chart. Its bars persist, so they slide between tests. */
function chart(title: string, more: string, less: string, format: (n: number) => string) {
  const root = el("figure", "chart");
  const best = el("strong");
  const caption = el("figcaption", "", title);
  const lanes = NAMES.map((_, i) => {
    const lane = el("div", i === 0 ? "lane us" : "lane");
    const [name, ratio, bar, value] = [el("b"), el("small"), el("i"), el("span")];
    const track = el("div", "track");
    track.append(bar, value);
    lane.append(name, ratio, track);
    return { lane, name, ratio, bar, value };
  });
  root.append(caption, best, ...lanes.map((l) => l.lane));
  return {
    root,
    show(values: (number | null)[] | undefined, rows: string[], headline: string) {
      root.hidden = !values;
      if (!values) return;
      const ours = values[0] ?? 1;
      const max = Math.max(...values.map((v) => v ?? 0));
      best.textContent = `${times((values.at(-1) ?? 1) / ours)} ${headline}`;
      lanes.forEach((l, i) => {
        l.lane.hidden = i >= rows.length;
        const v = values[i];
        l.name.textContent = rows[i] ?? "";
        l.bar.style.setProperty("--w", String((v ?? 0) / max));
        l.bar.hidden = v == null;
        l.value.textContent = v == null ? "Not supported" : format(v);
        l.ratio.textContent = !i || v == null ? "" : v >= ours ? `${times(v / ours)} ${more}` : `${times(ours / v)} ${less}`;
      });
    },
  };
}

/** Every number at once, for reading and for screen readers. */
function table() {
  const t = el("table");
  const head = el("tr");
  for (const h of ["Test", ...NAMES]) head.append(el("th", "", h));
  t.append(head);
  for (const test of TESTS) {
    for (const run of test.runs) {
      if (run.rows) continue;
      const row = el("tr");
      row.append(el("th", "", `${test.name}, ${run.name.toLowerCase()}`));
      run.time.forEach((v, i) => {
        const m = run.memory?.[i];
        row.append(el("td", "", v == null || m == null ? "Not supported" : `${ms(v)} · ${mb(m)}`));
      });
      t.append(row);
    }
  }
  return t;
}

export function initBench(root: HTMLElement) {
  let test = 0;
  let run = 1;
  const tabs = el("div", "tabs");
  const runs = el("div", "runs");
  const what = el("p", "what-ran");
  const note = el("p", "bench-note");
  const charts = el("div", "charts");
  const time = chart("Time", "longer", "less time", ms);
  const memory = chart("Peak memory", "more", "less", mb);
  tabs.setAttribute("role", "group");
  tabs.setAttribute("aria-label", "What was measured");
  runs.setAttribute("role", "group");
  runs.setAttribute("aria-label", "How much");
  what.setAttribute("aria-live", "polite");
  charts.append(time.root, memory.root);

  const button = (name: string, on: boolean, pick: () => void) => {
    const b = el("button", "", name);
    b.setAttribute("type", "button");
    b.setAttribute("aria-pressed", String(on));
    b.addEventListener("click", () => {
      pick();
      show();
      play("cluck");
    });
    return b;
  };
  const tabButtons = TESTS.map((t, i) =>
    button(t.name, i === test, () => {
      test = i;
      run = Math.min(run, t.runs.length - 1);
    }),
  );
  tabs.append(...tabButtons);

  let shown = -1;
  function show() {
    const { runs: list } = TESTS[test];
    const r = list[run];
    tabButtons.forEach((b, i) => b.setAttribute("aria-pressed", String(i === test)));
    if (shown !== test) {
      shown = test;
      runs.replaceChildren(...list.map((x, i) => button(x.name, i === run, () => (run = i))));
    }
    [...runs.children].forEach((b, i) => b.setAttribute("aria-pressed", String(i === run)));
    what.textContent = r.what;
    note.textContent = r.note ?? "";
    const rows = r.rows ?? NAMES;
    charts.classList.toggle("solo", !r.memory);
    time.show(r.time, rows, r.rows ? "faster the second time" : "faster than Chromium");
    memory.show(r.memory, rows, "less than Chromium");
  }
  show();

  const all = el("details");
  all.append(el("summary", "", "See every number"), table());
  root.append(tabs, runs, what, charts, note, all);

  // Bars grow from zero the first time they are seen.
  charts.classList.add("wait");
  new IntersectionObserver(
    (entries, io) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      charts.classList.remove("wait");
      io.disconnect();
    },
    { threshold: 0.3 },
  ).observe(charts);
}
