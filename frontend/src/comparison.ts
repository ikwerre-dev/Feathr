// The comparison page: how two browsers did in the same tests.
// bench/comparison/summary.py writes the numbers; do not edit them by hand.

import groups from "./comparison.json";
import { h } from "./dom";

const NAMES = ["Headless Chicken", "blood-browser"];
/** Differences smaller than this are not worth telling apart. */
const EVEN = 1.05;

const number = (n: number) => n.toLocaleString("en", { maximumSignificantDigits: 3 });
const time = (n: number) => (n >= 1000 ? `${number(n / 1000)} s` : `${number(n)} ms`);
const memory = (n: number) => `${number(n)} MB`;

/** 0 or 1 for the browser with the smaller number, null if they are even. */
function winner([ours, theirs]: number[]): 0 | 1 | null {
  if (Math.max(ours, theirs) / Math.min(ours, theirs) < EVEN) return null;
  return ours < theirs ? 0 : 1;
}

function verdict(values: number[], word: string): string {
  const best = winner(values);
  if (best === null) return "About even";
  const ratio = values[1 - best] / values[best];
  const much = ratio < 1.95 ? `${Math.round((1 - 1 / ratio) * 100)}%` : `${number(Math.round(ratio * 10) / 10)}×`;
  return `${best === 0 ? "Chicken" : NAMES[1]} ${much} ${word}`;
}

function chart(title: string, values: number[], word: string, format: (n: number) => string) {
  const best = winner(values);
  const max = Math.max(...values);
  return h(
    "figure",
    {},
    h("figcaption", {}, title, h("b", {}, verdict(values, word))),
    ...values.map((v, i) =>
      h(
        "div",
        { class: `bar${i === 0 ? " us" : ""}${best === i ? " best" : ""}` },
        h("span", {}, NAMES[i]),
        h("i", { style: `--w: ${v / max}` }),
        h("strong", {}, format(v)),
      ),
    ),
  );
}

document.getElementById("groups")?.replaceChildren(
  ...groups.map((group) =>
    h(
      "section",
      {},
      h("h2", {}, group.name),
      h("p", {}, group.what),
      ...group.tests.map((test) =>
        h(
          "article",
          { class: "test" },
          h("h3", {}, test.name),
          chart("Time", test.time, "less time", time),
          chart("Memory", test.memory, "less memory", memory),
        ),
      ),
    ),
  ),
);

const tests = groups.flatMap((group) => group.tests);
const wins = (name: string, results: number[][]) => {
  const count = (who: 0 | 1 | null) => results.filter((r) => winner(r) === who).length;
  const part = (n: number, label: string, kind: string) =>
    h("div", { class: kind, style: `flex-grow: ${n}` }, h("strong", {}, n), h("span", {}, label));
  return h(
    "div",
    {},
    h("h2", {}, name),
    h("div", { class: "tally" }, part(count(0), "Chicken", "us"), part(count(null), "Even", "even"), part(count(1), "blood-browser", "them")),
  );
};
document
  .getElementById("score")
  ?.replaceChildren(wins("Speed", tests.map((t) => t.time)), wins("Memory", tests.map((t) => t.memory)));
