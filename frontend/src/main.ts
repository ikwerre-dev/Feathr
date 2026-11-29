import "./style.css";
import { api, ApiError, type BatchResponse, type Extract, type PageReport } from "./api";
import { h, kb, ms, splitList } from "./dom";

const $ = <T extends HTMLElement>(sel: string) => document.querySelector(sel) as T;

// ---- Tabs ---------------------------------------------------------------

document.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((tab) => {
  tab.addEventListener("click", () => {
    document.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((t) => {
      const active = t === tab;
      t.setAttribute("aria-selected", String(active));
      $<HTMLElement>(`#tab-${t.dataset.tab}`).hidden = !active;
    });
  });
});

// ---- Health -------------------------------------------------------------

async function checkHealth() {
  const pill = $<HTMLSpanElement>("#health");
  try {
    const { version } = await api.health();
    pill.textContent = `API online · v${version}`;
    pill.className = "pill ok";
  } catch {
    pill.textContent = "API offline · run `feathr serve`";
    pill.className = "pill bad";
  }
}
checkHealth();
setInterval(checkHealth, 5000);

// ---- Shared rendering ---------------------------------------------------

function errorCard(err: unknown): HTMLElement {
  const e = err instanceof ApiError ? err : new ApiError("unknown", String(err));
  return h("div", { class: "card error" }, h("strong", {}, e.code), " ", e.message);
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
      { class: "bar" },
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
  };
  out.replaceChildren(h("div", { class: "card muted" }, "Opening…"));
  try {
    out.replaceChildren(renderReport(await api.open(String(form.get("url")), lastExtract)));
  } catch (err) {
    out.replaceChildren(errorCard(err));
  }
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
  out.replaceChildren(h("div", { class: "card muted" }, `Opening ${urls.length} pages concurrently…`));
  try {
    out.replaceChildren(renderBatch(await api.batch(urls, { selectors }), selectors));
  } catch (err) {
    out.replaceChildren(errorCard(err));
  }
});

// ---- Screenshot ---------------------------------------------------------

let lastImageUrl: string | null = null;

$<HTMLFormElement>("#shot-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = new FormData(event.target as HTMLFormElement);
  const out = $<HTMLDivElement>("#shot-result");
  out.replaceChildren(h("div", { class: "card muted" }, "Rendering…"));
  try {
    const { image, meta } = await api.screenshot(String(form.get("url")), {
      width: Number(form.get("width")),
      height: Number(form.get("height")),
      scale: Number(form.get("scale")),
      full_page: form.get("full_page") === "on",
      js: form.get("js") === "on",
    });
    if (lastImageUrl) URL.revokeObjectURL(lastImageUrl);
    lastImageUrl = URL.createObjectURL(image);
    const t = meta.timings;
    out.replaceChildren(
      h(
        "div",
        { class: "card result" },
        h(
          "div",
          { class: "result-head" },
          h("div", {}, h("h2", {}, meta.title ?? "(no title)"), h("span", { class: "muted" }, `${meta.width}×${meta.height} · ${kb(meta.bytes)} · ${meta.resources_loaded} resources`)),
          h("a", { class: "pill ok", href: lastImageUrl, download: "feathr.png" }, "Download PNG"),
        ),
        h(
          "div",
          { class: "legend" },
          ...["fetch_ms", "js_ms", "resources_ms", "layout_ms", "paint_ms", "encode_ms"].map((k) => h("span", {}, `${k.replace("_ms", "")} ${ms(t[k] ?? 0)}`)),
          h("strong", {}, `total ${ms(t.total_ms ?? 0)}`),
        ),
        h("div", { class: "shot" }, h("img", { src: lastImageUrl, alt: `Screenshot of ${meta.final_url}` })),
      ),
    );
  } catch (err) {
    out.replaceChildren(errorCard(err));
  }
});
