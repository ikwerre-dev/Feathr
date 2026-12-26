import { api, ApiError, watchBudget, type Budget, type BatchResponse, type Extract, type PageReport, type Step, type StepResult, type Stage } from "./api";
import { h, kb, ms, splitList } from "./dom";
import { initLive } from "./live";

const $ = <T extends HTMLElement>(sel: string) => document.querySelector(sel) as T;

// ---- Tabs ---------------------------------------------------------------

document.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((tab) => {
  tab.addEventListener("click", () => {
    document.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((t) => {
      const active = t === tab;
      t.setAttribute("aria-selected", String(active));
      $<HTMLElement>(`#tab-${t.dataset.tab}`).hidden = !active;
    });
    if (tab.dataset.tab !== "live") live.stop();
    showCommand();
  });
});

// ---- Status: is the API up, and how much may this visitor still ask? ----

const health = $<HTMLElement>("#health");
let budget: Budget | null = null;
let online = false;

function showStatus() {
  health.dataset.state = online ? "ok" : "bad";
  health.querySelector(".beat")!.classList.toggle("on", online);
  health.lastElementChild!.textContent = !online
    ? "Asleep: the API is not running"
    : budget
      ? `${budget.left} of ${budget.limit} requests left`
      : "Awake";
}

async function checkHealth() {
  online = await api.health().then(() => true, () => false);
  showStatus();
}
checkHealth();
setInterval(() => {
  // The budget refills evenly over a minute.
  if (budget) budget.left = Math.min(budget.limit, budget.left + Math.round(budget.limit / 12));
  if (!document.hidden) checkHealth();
}, 5000);
watchBudget((next) => {
  budget = next;
  online = true;
  showStatus();
});

// ---- Requests: one at a time per form, none while over the limit --------

const submits = [...document.querySelectorAll<HTMLButtonElement>("form button[type=submit]")];
/** Forms at work, by their button, which cancels them. */
const running = new Map<HTMLButtonElement, AbortController>();
/** Give up on a request after this many seconds. */
const PATIENCE = 60;
let blockedUntil = 0;
let blockTimer = 0;

function refreshButtons() {
  const wait = Math.ceil((blockedUntil - Date.now()) / 1000);
  document.body.dataset.busy = String(running.size > 0);
  for (const button of submits) {
    button.dataset.label ??= button.textContent ?? "";
    // The live window's button doubles as "Stop", so leave that alone.
    if (button.dataset.live === "true") continue;
    const busy = running.has(button);
    button.disabled = !busy && wait > 0;
    button.textContent = busy ? "Cancel" : wait > 0 ? `Wait ${wait} s` : button.dataset.label;
  }
  clearTimeout(blockTimer);
  if (wait > 0) blockTimer = setTimeout(refreshButtons, 1000);
}
refreshButtons();

function noteLimit(err: unknown) {
  // The daily live time running out does not hold up the other tools.
  if (!(err instanceof ApiError) || err.code !== "rate_limited") return;
  blockedUntil = Date.now() + err.retryAfter * 1000;
  if (budget) budget.left = 0;
  showStatus();
  refreshButtons();
}

// Submitting a form that is at work cancels it, before its own handler runs.
document.addEventListener(
  "submit",
  (event) => {
    const button = (event.target as HTMLElement).querySelector<HTMLButtonElement>("button[type=submit]")!;
    const job = running.get(button);
    if (!job) return;
    event.preventDefault();
    event.stopPropagation();
    job.abort(new ApiError("cancelled", "You stopped it."));
  },
  true,
);

const STAGES: Record<Stage, string> = {
  loading: "Waiting for the site\u2026",
  running: "Running the page's scripts\u2026",
  drawing: "Loading images and drawing\u2026",
};

/** Runs a form's request and shows its result, or what went wrong. */
async function work(
  form: HTMLFormElement,
  out: HTMLElement,
  note: string,
  job: (signal: AbortSignal, onStage: (stage: Stage) => void) => Promise<HTMLElement>,
) {
  const button = form.querySelector<HTMLButtonElement>("button[type=submit]")!;
  const abort = new AbortController();
  running.set(button, abort);
  refreshButtons();
  const clock = h("span", { class: "clock" });
  const status = h("span", { role: "status" }, note);
  let stage: Stage | undefined;
  out.replaceChildren(h("div", { class: "card muted" }, status, clock));
  let seconds = 0;
  const ticking = setInterval(() => {
    seconds += 1;
    clock.textContent = ` ${seconds} s${seconds >= 8 && (!stage || stage === "loading") ? " · the site is slow to answer" : ""}`;
    if (seconds >= PATIENCE) abort.abort(new ApiError("gave_up", `No answer after ${PATIENCE} seconds. Try again, or try another page.`));
  }, 1000);
  try {
    out.replaceChildren(
      await job(abort.signal, (next) => {
        stage = next;
        status.textContent = STAGES[next];
      }),
    );
  } catch (err) {
    out.replaceChildren(errorCard(err));
    noteLimit(err);
  } finally {
    clearInterval(ticking);
    running.delete(button);
    refreshButtons();
  }
}

// ---- Shared rendering ---------------------------------------------------

const HEADLINES: Record<string, string> = {
  rate_limited: "Easy, the chicken needs a breather.",
  over_rate_limit: "That is too much in one go.",
  private_address: "The chicken stays out of there.",
  cancelled: "Stopped.",
  gave_up: "That took too long.",
  unreachable: "Nobody is home.",
};

function errorCard(err: unknown): HTMLElement {
  const e = err instanceof ApiError ? err : new ApiError("unknown", String(err));
  return h("div", { class: "card error", role: "alert" }, h("strong", {}, HEADLINES[e.code] ?? "That did not work."), e.message);
}

function timingBar(report: PageReport): HTMLElement {
  const t = report.timings;
  const total = Math.max(t.total_ms, 0.001);
  const seg = (label: string, value: number, cls: string) => {
    const el = h("span", { class: `seg ${cls}`, title: `${label}: ${ms(value)}` });
    el.style.width = `${Math.max((value / total) * 100, 1)}%`;
    return el;
  };
  return h(
    "div",
    { class: "timing" },
    h(
      "div",
      { class: "bar-chart" },
      seg("fetch", t.fetch_ms, "fetch"),
      seg("parse", t.parse_ms, "parse"),
      seg("js", t.js_ms, "js"),
      seg("extract", t.extract_ms, "extract"),
    ),
    h(
      "div",
      { class: "legend" },
      h("span", {}, h("i", { class: "fetch" }), `fetch ${ms(t.fetch_ms)}`),
      h("span", {}, h("i", { class: "parse" }), `parse + sign ${ms(t.parse_ms)}`),
      t.js_ms > 0 ? h("span", {}, h("i", { class: "js" }), `javascript ${ms(t.js_ms)}`) : null,
      h("span", {}, h("i", { class: "extract" }), `extract ${ms(t.extract_ms)}`),
      h("strong", {}, `total ${ms(t.total_ms)}`),
    ),
  );
}

// ---- Open a page --------------------------------------------------------

let lastExtract: Extract = { selectors: [] };

function renderReport(report: PageReport): HTMLElement {
  const remember = h("button", { class: "ghost", type: "button" }, "Remember this page type");
  remember.addEventListener("click", async () => {
    try {
      await api.storePlan(report.signature, { selectors: lastExtract.selectors, learned_from: report.url });
      remember.textContent = "Saved ✓ open a similar page to see it recognised";
      remember.setAttribute("disabled", "");
    } catch (err) {
      remember.replaceWith(errorCard(err));
    }
  });

  const plan = report.plan
    ? h(
        "div",
        { class: "plan" },
        h("strong", {}, report.plan.exact ? "Known page type" : "Similar page type"),
        ` · ${Math.round(report.plan.similarity * 100)}% match, plan reused: `,
        h("code", {}, JSON.stringify(report.plan.plan)),
      )
    : null;

  const matches = Object.entries(report.matches).map(([selector, items]) =>
    h(
      "div",
      { class: "match" },
      h("h4", {}, h("code", {}, selector), ` · ${items.length}`),
      items.length
        ? h("ol", {}, ...items.slice(0, 20).map((i) => h("li", {}, i.text || h("em", {}, `<${i.tag}>`))))
        : h("p", { class: "muted" }, "No matches"),
    ),
  );

  return h(
    "div",
    { class: "card result" },
    h(
      "div",
      { class: "result-head" },
      h("div", {}, h("h2", {}, report.title ?? "(no title)"), h("a", { href: report.final_url, target: "_blank", rel: "noreferrer" }, report.final_url)),
      h("span", { class: `pill ${report.status < 400 ? "ok" : "bad"}` }, `HTTP ${report.status}`),
    ),
    plan,
    timingBar(report),
    report.js
      ? h(
          "p",
          { class: report.js.errors.length ? "js-note warn" : "js-note" },
          `JavaScript: ${report.js.scripts_run} script(s), ${report.js.timers_run} timer(s), ${report.js.errors.length} error(s)`,
          report.js.timed_out ? " · stopped at the time budget" : "",
        )
      : null,
    h(
      "dl",
      { class: "facts" },
      h("dt", {}, "Size"), h("dd", {}, kb(report.bytes)),
      h("dt", {}, "Elements"), h("dd", {}, report.element_count),
      h("dt", {}, "Structure"), h("dd", {}, h("code", {}, report.signature.structure)),
      h("dt", {}, "Content"), h("dd", {}, h("code", {}, report.signature.content)),
      h("dt", {}, "Simhash"), h("dd", {}, h("code", {}, report.signature.simhash)),
    ),
    remember,
    ...matches,
    report.links
      ? h(
          "details",
          {},
          h("summary", {}, `Links · ${report.links.length}`),
          h("ul", { class: "links" }, ...report.links.slice(0, 100).map((l) => h("li", {}, h("a", { href: l.href, target: "_blank", rel: "noreferrer" }, l.text || l.href)))),
        )
      : null,
    report.text !== undefined
      ? h("details", {}, h("summary", {}, `Visible text · ${report.text.length} chars`), h("p", { class: "text" }, report.text))
      : null,
  );
}

$<HTMLFormElement>("#open-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = new FormData(event.target as HTMLFormElement);
  const out = $<HTMLDivElement>("#open-result");
  lastExtract = {
    selectors: splitList(String(form.get("selectors"))),
    links: form.get("links") === "on",
    text: form.get("text") === "on",
    js: form.get("js") === "on",
    wait_for: String(form.get("wait_for") ?? "").trim() || undefined,
  };
  await work(event.target as HTMLFormElement, out, "Opening…", async (signal, onStage) =>
    renderReport(await api.open(String(form.get("url")), lastExtract, signal, onStage)),
  );
});

// ---- Batch --------------------------------------------------------------

function renderBatch(res: BatchResponse, selectors: string[]): HTMLElement {
  const perSecond = res.results.length / Math.max(res.total_ms / 1000, 0.001);
  const rows = res.results.map(({ url, report, error }) =>
    h(
      "tr",
      {},
      h("td", { class: "url" }, url),
      report
        ? h("td", {}, h("span", { class: `pill ${report.status < 400 ? "ok" : "bad"}` }, report.status))
        : h("td", {}, h("span", { class: "pill bad" }, error?.code ?? "error")),
      h("td", {}, report?.title ?? error?.message ?? ""),
      h("td", {}, selectors[0] && report ? report.matches[selectors[0]]?.length ?? 0 : ""),
      h("td", { class: "num" }, report ? ms(report.timings.total_ms) : ""),
      h("td", {}, report ? h("code", {}, report.signature.structure.slice(0, 8)) : ""),
    ),
  );
  return h(
    "div",
    { class: "card" },
    h(
      "div",
      { class: "stats" },
      h("div", {}, h("strong", {}, ms(res.total_ms)), h("span", {}, "wall time")),
      h("div", {}, h("strong", {}, perSecond.toFixed(1)), h("span", {}, "pages / second")),
      h("div", {}, h("strong", {}, `${res.ok} / ${res.results.length}`), h("span", {}, "succeeded")),
    ),
    h(
      "div",
      { class: "table-wrap" },
      h(
        "table",
        {},
        h("thead", {}, h("tr", {}, h("th", {}, "URL"), h("th", {}, "Status"), h("th", {}, "Title"), h("th", {}, selectors[0] ? `${selectors[0]} matches` : ""), h("th", { class: "num" }, "Time"), h("th", {}, "Structure"))),
        h("tbody", {}, ...rows),
      ),
    ),
  );
}

$<HTMLFormElement>("#batch-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = new FormData(event.target as HTMLFormElement);
  const urls = String(form.get("urls")).split("\n").map((u) => u.trim()).filter(Boolean);
  const selectors = splitList(String(form.get("selectors")));
  const out = $<HTMLDivElement>("#batch-result");
  await work(event.target as HTMLFormElement, out, `Opening ${urls.length} pages at once…`, async (signal) =>
    renderBatch(await api.batch(urls, { selectors }, signal), selectors),
  );
});

// ---- Screenshot ---------------------------------------------------------

let lastImageUrl: string | null = null;

// Choosing a screen fills in its size; changing the size makes it custom.
const shotForm = $<HTMLFormElement>("#shot-form");
shotForm.addEventListener("input", (event) => {
  const field = (name: string) => shotForm.elements.namedItem(name) as HTMLInputElement;
  const { name } = event.target as HTMLInputElement;
  const screen = field("screen");
  if (name === "screen" && screen.value) {
    [field("width").value, field("height").value, field("scale").value] = screen.value.split("x");
    field("mobile").checked = screen.value.startsWith("390x");
  } else if (name === "width" || name === "height") {
    screen.value = "";
  }
});

shotForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = new FormData(event.target as HTMLFormElement);
  const out = $<HTMLDivElement>("#shot-result");
  await work(event.target as HTMLFormElement, out, "Opening…", async (signal, onStage) => {
    const { image, meta } = await api.screenshot(String(form.get("url")), {
      width: Number(form.get("width")),
      height: Number(form.get("height")),
      scale: Number(form.get("scale")),
      zoom: Number(form.get("zoom")),
      mobile: form.get("mobile") === "on",
      full_page: form.get("full_page") === "on",
      js: form.get("js") === "on",
      wait_for: String(form.get("wait_for") ?? "").trim() || undefined,
    }, signal, onStage);
    if (lastImageUrl) URL.revokeObjectURL(lastImageUrl);
    lastImageUrl = URL.createObjectURL(image);
    const t = meta.timings;
    return h(
        "div",
        { class: "card result" },
        h(
          "div",
          { class: "result-head" },
          h("div", {}, h("h2", {}, meta.title ?? "(no title)"), h("span", { class: "muted" }, `${meta.width}×${meta.height} · ${kb(meta.bytes)} · ${meta.resources_loaded} resources`)),
          h("a", { class: "pill ok", href: lastImageUrl, download: "headless-chicken.png" }, "Download PNG"),
        ),
        h(
          "div",
          { class: "legend" },
          ...["fetch_ms", "js_ms", "resources_ms", "layout_ms", "paint_ms", "encode_ms"].map((k) => h("span", {}, `${k.replace("_ms", "")} ${ms(t[k] ?? 0)}`)),
          h("strong", {}, `total ${ms(t.total_ms ?? 0)}`),
        ),
        h("div", { class: "shot" }, h("img", { src: lastImageUrl, alt: `Screenshot of ${meta.final_url}`, style: `max-width: ${meta.width / Number(form.get("scale"))}px` })),
      );
  });
});

// ---- Live ---------------------------------------------------------------

const liveForm = $<HTMLFormElement>("#live-form");
const live = initLive(liveForm, {
  interval: () => Number(new FormData(liveForm).get("interval")),
  duration: 300_000,
  onError: noteLimit,
});

// ---- Automate -----------------------------------------------------------

interface Example {
  name: string;
  url: string;
  wait_for?: string;
  steps: Step[];
}

const EXAMPLES: Example[] = [
  {
    name: "Log in and read quotes (quotes.toscrape.com)",
    url: "https://quotes.toscrape.com/login",
    steps: [
      { action: "fill", selector: "#username", text: "demo" },
      { action: "fill", selector: "#password", text: "demo" },
      { action: "click", selector: "text=Login" },
      { action: "extract", selectors: [".quote .author"] },
      { action: "click", selector: "text=Next" },
      { action: "screenshot", width: 1024, height: 700 },
    ],
  },
  {
    name: "Add todos in a Vue app (TodoMVC)",
    url: "https://todomvc.com/examples/vue/dist/",
    wait_for: ".new-todo",
    steps: [
      { action: "type", selector: ".new-todo", text: "Buy milk\n" },
      { action: "type", selector: ".new-todo", text: "Walk dog\n" },
      { action: "click", selector: ".todo-list li:first-child .toggle" },
      { action: "extract", selectors: [".todo-count"] },
      { action: "screenshot", width: 800, height: 420 },
    ],
  },
  {
    name: "Read Hacker News, list what can be clicked",
    url: "https://news.ycombinator.com",
    steps: [
      { action: "extract", selectors: [".titleline > a"] },
      { action: "snapshot" },
      { action: "eval", script: "document.querySelectorAll('.athing').length" },
    ],
  },
];

const exampleSelect = $<HTMLSelectElement>("#auto-example");
const autoForm = $<HTMLFormElement>("#auto-form");
EXAMPLES.forEach((ex, i) => exampleSelect.append(h("option", { value: String(i) }, ex.name)));

function loadExample(ex: Example) {
  (autoForm.elements.namedItem("url") as HTMLInputElement).value = ex.url;
  (autoForm.elements.namedItem("wait_for") as HTMLInputElement).value = ex.wait_for ?? "";
  // One step per line reads better than either compact or indented JSON.
  (autoForm.elements.namedItem("steps") as HTMLTextAreaElement).value =
    "[\n" + ex.steps.map((s) => "  " + JSON.stringify(s)).join(",\n") + "\n]";
}
exampleSelect.addEventListener("change", () => loadExample(EXAMPLES[Number(exampleSelect.value)]));
loadExample(EXAMPLES[0]);

const stepImages: string[] = [];

function describeStep(step: Step | undefined): string {
  if (!step) return "";
  const list = Array.isArray(step.selectors) ? step.selectors.join(", ") : undefined;
  const target = step.selector ?? step.url ?? step.key ?? step.wait_for ?? step.script ?? list;
  const extra = step.text ?? step.value;
  return [target, extra !== undefined ? `\u2190 ${JSON.stringify(extra)}` : ""].filter(Boolean).join(" ");
}

function stepDetail(r: StepResult): (HTMLElement | null)[] {
  const out: (HTMLElement | null)[] = [];
  if (r.error) out.push(h("p", { class: "step-error" }, h("strong", {}, r.error.code), " ", r.error.message));
  if (r.navigated) out.push(h("p", { class: "muted small" }, `\u2192 ${r.title ?? "(no title)"} \u00b7 HTTP ${r.status ?? "?"} \u00b7 ${r.url}`));
  if (r.found === false) out.push(h("p", { class: "muted small" }, "wait_for did not match"));
  if (r.value !== undefined) out.push(h("pre", { class: "value" }, JSON.stringify(r.value, null, 2)));
  if (r.matches) {
    for (const [sel, items] of Object.entries(r.matches)) {
      out.push(
        h(
          "div",
          { class: "match" },
          h("h4", {}, h("code", {}, sel), ` \u00b7 ${items.length}`),
          items.length
            ? h("ol", {}, ...items.slice(0, 15).map((i) => h("li", {}, i.text || h("em", {}, `<${i.tag}>`))))
            : h("p", { class: "muted" }, "No matches"),
        ),
      );
    }
  }
  if (r.text !== undefined) out.push(h("details", {}, h("summary", {}, `Visible text \u00b7 ${r.text.length} chars`), h("p", { class: "text" }, r.text)));
  if (r.links) out.push(h("details", {}, h("summary", {}, `Links \u00b7 ${r.links.length}`), h("ul", { class: "links" }, ...r.links.slice(0, 100).map((l) => h("li", {}, l.text || l.href)))));
  if (r.elements) {
    out.push(
      h(
        "details",
        { open: "" },
        h("summary", {}, `Interactive elements \u00b7 ${r.elements.length}`),
        h(
          "div",
          { class: "table-wrap snapshot" },
          h(
            "table",
            {},
            h("thead", {}, h("tr", {}, h("th", {}, "Role"), h("th", {}, "Text"), h("th", {}, "Selector"))),
            h("tbody", {}, ...r.elements.slice(0, 200).map((e) => h("tr", {}, h("td", {}, e.role), h("td", {}, e.text), h("td", {}, h("code", {}, e.selector))))),
          ),
        ),
      ),
    );
  }
  if (r.png_base64) {
    const bytes = Uint8Array.from(atob(r.png_base64), (c) => c.charCodeAt(0));
    const src = URL.createObjectURL(new Blob([bytes], { type: "image/png" }));
    stepImages.push(src);
    out.push(h("div", { class: "shot" }, h("img", { src, alt: `Screenshot of ${r.url}` })));
  }
  if (r.js_errors?.length) out.push(h("p", { class: "js-note warn" }, `JavaScript errors: ${r.js_errors.join(" \u00b7 ")}`));
  return out;
}

autoForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = new FormData(autoForm);
  const out = $<HTMLDivElement>("#auto-result");
  let steps: Step[];
  try {
    steps = JSON.parse(String(form.get("steps")));
    if (!Array.isArray(steps)) throw new Error("Steps must be a JSON array.");
  } catch (err) {
    out.replaceChildren(errorCard(new ApiError("invalid_steps", err instanceof Error ? err.message : String(err))));
    return;
  }
  await work(autoForm, out, `Running ${steps.length} steps\u2026`, async (signal) => {
    const res = await api.run(String(form.get("url")), steps, {
      wait_for: String(form.get("wait_for") ?? "").trim() || undefined,
    }, signal);
    stepImages.splice(0).forEach((u) => URL.revokeObjectURL(u));
    // The server reports the initial page load as a `goto` step first.
    const url = String(form.get("url"));
    const sent: Step[] = [{ action: "goto", url }, ...steps];
    const skipped = sent.length - res.steps.length;
    return h(
        "div",
        { class: "card result" },
        h(
          "div",
          { class: "result-head" },
          h("div", {}, h("h2", {}, res.title ?? "(no title)"), h("a", { href: res.url, target: "_blank", rel: "noreferrer" }, res.url)),
          h("span", { class: `pill ${res.ok ? "ok" : "bad"}` }, res.ok ? `All ${res.steps.length} steps passed` : "Stopped at a failed step"),
        ),
        h("p", { class: "muted small" }, `Total ${ms(res.total_ms)}`, skipped > 0 ? ` \u00b7 ${skipped} step(s) not run` : ""),
        h(
          "ol",
          { class: "steps" },
          ...res.steps.map((r, i) =>
            h(
              "li",
              { class: r.ok ? "" : "failed" },
              h(
                "div",
                { class: "step-head" },
                h("span", { class: `pill ${r.ok ? "ok" : "bad"}` }, r.ok ? "ok" : "failed"),
                h("strong", {}, r.action),
                h("code", { class: "step-target" }, describeStep(sent[i])),
                h("span", { class: "muted small num" }, ms(r.elapsed_ms)),
              ),
              ...stepDetail(r),
            ),
          ),
        ),
      );
  });
});

// ---- The same request as a command ----------------------------------------

/** Quotes an argument for the shell, if it needs it. */
const quote = (arg: string) => (/^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replaceAll("'", `'\\''`)}'`);

function command(): string {
  const tab = $<HTMLElement>('[data-tab][aria-selected="true"]').dataset.tab!;
  const form = new FormData($<HTMLFormElement>(`#${tab}-form`));
  const get = (name: string) => String(form.get(name) ?? "").trim();
  const selectors = () => splitList(get("selectors")).flatMap((s) => ["-s", s]);
  const wait = get("wait_for") ? ["--wait-for", get("wait_for")] : [];
  const flag = (on: boolean, name: string) => (on ? [name] : []);
  const args = {
    open: () => ["open", get("url"), ...selectors(), ...wait, ...flag(!!get("links"), "--links"), ...flag(!!get("text"), "--text"), ...flag(!get("js"), "--no-js")],
    shot: () => [
      "screenshot", get("url"), "-o", "page.png", ...flag(!!get("mobile"), "--mobile"), "--width", get("width"), "--height", get("height"),
      ...(get("scale") === (get("mobile") ? "2" : "1") ? [] : ["--scale", get("scale")]),
      ...(get("zoom") === "1" ? [] : ["--zoom", get("zoom")]), ...wait, ...flag(!!get("full_page"), "--full-page"), ...flag(!get("js"), "--no-js"),
    ],
    live: () => ["stream", get("url"), "-i", String(Number(get("interval")) / 1000), "-o", "frames"],
    auto: () => ["run", get("url"), "@steps.json", ...wait],
    batch: () => ["batch", "urls.txt", ...selectors()],
  }[tab]!();
  return ["headless-chicken", ...args].map(quote).join(" ");
}

const sameCmd = $<HTMLElement>("#same-cmd");
const sameCopy = $<HTMLButtonElement>("#same-copy");
function showCommand() {
  sameCmd.textContent = command();
  sameCopy.textContent = "Copy";
}
document.addEventListener("input", showCommand);
document.addEventListener("change", showCommand); // after an example filled the form
showCommand();
sameCopy.addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(sameCmd.textContent ?? "");
    sameCopy.textContent = "Copied";
  } catch {
    getSelection()?.selectAllChildren(sameCmd); // no clipboard access: select it instead
  }
});
