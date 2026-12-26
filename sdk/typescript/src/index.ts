/**
 * Client for the Headless Chicken headless browser.
 *
 * `launch` starts the browser on this computer; `connect` uses a server that
 * is already running. Both give the same `Browser`.
 */
import { type ChildProcess, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { createInterface } from "node:readline";

/** How long to let a page run. */
export interface WaitOptions {
  /** Keep the page running until this CSS selector matches. */
  waitFor?: string;
  /** `load` stops right after the load event; `idle` also runs timers. */
  waitUntil?: "load" | "idle";
  /** Virtual time timers may cover, in milliseconds. */
  waitMs?: number;
}

/** Settings of one page load. */
export interface PageOptions extends WaitOptions {
  /** Run the page's JavaScript (the default). */
  js?: boolean;
  /** Skip files from well-known ad and tracking hosts. */
  blockTrackers?: boolean;
}

/** What to read from a page. */
export interface Extract {
  /** CSS selectors; each one's matches are returned under its key. */
  selectors?: string[];
  links?: boolean;
  text?: boolean;
  html?: boolean;
  markdown?: boolean;
  tables?: boolean;
  metadata?: boolean;
}

/** Size and kind of a picture. */
export interface ScreenshotOptions {
  width?: number;
  height?: number;
  fullPage?: boolean;
  /** Device pixels per CSS pixel, 0.25 to 4. */
  scale?: number;
  /** Page zoom, 0.25 to 4. */
  zoom?: number;
  /** Load the page as a phone does. */
  mobile?: boolean;
  format?: "png" | "jpeg";
  /** JPEG quality, 1 to 100. */
  quality?: number;
}

/** How a page is put on paper. */
export interface PdfOptions {
  paper?: "a3" | "a4" | "a5" | "letter" | "legal";
  landscape?: boolean;
  /** Millimetres. */
  margin?: number;
  /** Lay the page out for a window this wide and scale it to fit. */
  width?: number;
}

export interface ElementData {
  tag: string;
  text: string;
  attrs: Record<string, string>;
}

export interface Link {
  text: string;
  href: string;
}

export interface Table {
  caption?: string;
  headers: string[];
  rows: string[][];
}

export interface Metadata {
  title?: string;
  language?: string;
  canonical?: string;
  meta: Record<string, string>;
  links: Record<string, string[]>;
  /** Structured data (JSON-LD), as written in the page. */
  structured?: string[];
}

export interface Extracted {
  matches: Record<string, ElementData[]>;
  links?: Link[];
  text?: string;
  html?: string;
  markdown?: string;
  tables?: Table[];
  metadata?: Metadata;
}

/** What came back about a page. */
export interface PageReport extends Extracted {
  url: string;
  final_url: string;
  status: number;
  title: string | null;
  element_count: number;
  bytes: number;
  js?: { errors: string[]; console: { level: string; text: string }[]; [key: string]: unknown };
  timings: Record<string, number>;
  [key: string]: unknown;
}

/** Something a visitor can use, with a selector that finds it again. */
export interface SnapshotElement {
  selector: string;
  tag: string;
  role: string;
  text: string;
  href?: string;
  name?: string;
  value?: string;
}

/** What a step did. */
export interface StepResult extends Partial<Extracted> {
  action: string;
  ok: boolean;
  error?: { code: string; message: string };
  url: string;
  title?: string | null;
  navigated?: boolean;
  value?: unknown;
  elements?: SnapshotElement[];
  png_base64?: string;
  [key: string]: unknown;
}

/** A failure, with the stable `code` the server gives it. */
export class HeadlessChickenError extends Error {
  readonly code: string;
  readonly status: number | undefined;

  constructor(code: string, message: string, status?: number) {
    super(message);
    this.name = "HeadlessChickenError";
    this.code = code;
    this.status = status;
  }
}

export interface ConnectOptions {
  /** The token the server was started with. */
  token?: string;
  /** Milliseconds a request may take (default 120000). */
  timeout?: number;
}

export interface LaunchOptions {
  /** The program; by default `HEADLESS_CHICKEN_PATH` or `headless-chicken`. */
  path?: string;
  /** More arguments of `headless-chicken serve`, such as `--proxy`. */
  args?: string[];
  timeout?: number;
}

/** Uses a server that is already running. */
export function connect(url = "http://127.0.0.1:7070", options: ConnectOptions = {}): Browser {
  return new Browser(url, options);
}

/** Starts a browser on this computer. `close` ends it. */
export async function launch(options: LaunchOptions = {}): Promise<Browser> {
  const path = options.path ?? process.env["HEADLESS_CHICKEN_PATH"] ?? "headless-chicken";
  const token = randomBytes(16).toString("hex");
  const child = spawn(path, ["serve", "--addr", "127.0.0.1:0", ...(options.args ?? [])], {
    stdio: ["ignore", "ignore", "pipe"],
    env: { ...process.env, HEADLESS_CHICKEN_TOKEN: token, NO_COLOR: "1" },
  });
  const said: string[] = [];
  const address = await new Promise<string>((resolve, reject) => {
    child.once("error", (error: NodeJS.ErrnoException) => {
      const hint = `cannot start \`${path}\`; install it or set HEADLESS_CHICKEN_PATH`;
      reject(new HeadlessChickenError("not_started", error.code === "ENOENT" ? hint : error.message));
    });
    child.once("exit", () => reject(new HeadlessChickenError("not_started", said.join("\n") || "it stopped")));
    // Keep reading, or the program would wait for room to write.
    createInterface({ input: child.stderr }).on("line", (line) => {
      if (said.length < 50) said.push(line);
      const found = /listening.*?(127\.0\.0\.1:\d+)/.exec(line.replace(/\x1b\[\d*m/g, ""));
      if (found?.[1]) resolve(found[1]);
    });
  });
  child.unref();
  (child.stderr as unknown as { unref?: () => void }).unref?.();
  const end = () => child.kill();
  process.once("exit", end);
  child.once("exit", () => process.off("exit", end));
  const more = options.timeout === undefined ? {} : { timeout: options.timeout };
  return new Browser(`http://${address}`, { token, ...more }, child);
}

/** A browser: opens pages, takes pictures, and hands out live pages. */
export class Browser {
  readonly #url: string;
  readonly #token: string | undefined;
  readonly #timeout: number;
  readonly #child: ChildProcess | undefined;

  constructor(url: string, options: ConnectOptions = {}, child?: ChildProcess) {
    this.#url = url.replace(/\/+$/, "");
    this.#token = options.token;
    this.#timeout = options.timeout ?? 120_000;
    this.#child = child;
  }

  /** Opens a page, runs its scripts and reports on it. */
  open(url: string, options: Extract & PageOptions = {}): Promise<PageReport> {
    return this.#json("POST", "/v1/open", { url, ...options });
  }

  /** Opens many pages at once. Results are in order; failures are errors. */
  async openAll(
    urls: string[],
    options: Extract & PageOptions = {},
  ): Promise<(PageReport | HeadlessChickenError)[]> {
    const body = { urls, ...options };
    type Item = { report?: PageReport; error?: { code: string; message: string } };
    const { results } = await this.#json<{ results: Item[] }>("POST", "/v1/batch", body);
    return results.map(
      ({ report, error }) =>
        report ?? new HeadlessChickenError(error?.code ?? "failed", error?.message ?? "failed"),
    );
  }

  /** The page as Markdown. */
  async markdown(url: string, options: PageOptions = {}): Promise<string> {
    return (await this.open(url, { ...options, markdown: true })).markdown ?? "";
  }

  /** The visible text. */
  async text(url: string, options: PageOptions = {}): Promise<string> {
    return (await this.open(url, { ...options, text: true })).text ?? "";
  }

  /** The HTML after the page's scripts ran. */
  async html(url: string, options: PageOptions = {}): Promise<string> {
    return (await this.open(url, { ...options, html: true })).html ?? "";
  }

  /** Every link, with its whole address. */
  async links(url: string, options: PageOptions = {}): Promise<Link[]> {
    return (await this.open(url, { ...options, links: true })).links ?? [];
  }

  /** A picture of the page. */
  screenshot(url: string, options: ScreenshotOptions & PageOptions = {}): Promise<Buffer> {
    return this.#bytes("/v1/screenshot", { url, ...options });
  }

  /** The page as a PDF document. */
  pdf(url: string, options: PdfOptions & PageOptions = {}): Promise<Buffer> {
    return this.#bytes("/v1/pdf", { url, ...options });
  }

  /** A live page to click and type in, opened at `url` if given. */
  async newPage(url?: string, options: WaitOptions = {}): Promise<Page> {
    const body = url === undefined ? {} : { url, ...options };
    const { id, step } = await this.#json<{ id: string; step: StepResult | null }>(
      "POST",
      "/v1/sessions",
      body,
    );
    const page = new Page(
      (action) => this.#json("POST", `/v1/sessions/${id}/steps`, action),
      () => this.#json("DELETE", `/v1/sessions/${id}`),
    );
    if (step?.error) {
      await page.close();
      throw new HeadlessChickenError(step.error.code, step.error.message);
    }
    if (step) page.url = step.url;
    return page;
  }

  /** Ends the browser, if `launch` started it. */
  async close(): Promise<void> {
    const child = this.#child;
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    const gone = new Promise((resolve) => child.once("exit", resolve));
    child.ref();
    child.kill();
    await gone;
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }

  async #json<T>(method: string, path: string, body?: object): Promise<T> {
    const response = await this.#send(method, path, body);
    return response.status === 204 ? (undefined as T) : ((await response.json()) as T);
  }

  async #bytes(path: string, body: object): Promise<Buffer> {
    return Buffer.from(await (await this.#send("POST", path, body)).arrayBuffer());
  }

  async #send(method: string, path: string, body?: object): Promise<Response> {
    const headers: Record<string, string> = {};
    if (body) headers["content-type"] = "application/json";
    if (this.#token) headers["authorization"] = `Bearer ${this.#token}`;
    let response: Response;
    try {
      response = await fetch(this.#url + path, {
        method,
        headers,
        body: body ? JSON.stringify(plain(body)) : null,
        signal: AbortSignal.timeout(this.#timeout),
      });
    } catch (error) {
      if (error instanceof Error && error.name === "TimeoutError") {
        throw new HeadlessChickenError("timeout", "the browser took too long to answer");
      }
      const cause = error instanceof Error ? (error.cause ?? error) : error;
      throw new HeadlessChickenError("unreachable", `no browser at ${this.#url}: ${String(cause)}`);
    }
    if (response.ok) return response;
    const answer = await response.text();
    let error: { code?: string; message?: string } = {};
    try {
      error = JSON.parse(answer).error ?? {};
    } catch {
      // Not from the browser, but from something in front of it.
    }
    throw new HeadlessChickenError(
      error.code ?? "http_error",
      error.message ?? (answer.slice(0, 500) || `HTTP ${response.status}`),
      response.status,
    );
  }
}

/** Option names as the API writes them: `waitFor` is `wait_for`. */
function plain(options: object): Record<string, unknown> {
  return Object.fromEntries(
    Object.entries(options).map(([name, value]) => [
      name.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`),
      value,
    ]),
  );
}

type Act = (action: { action: string; [field: string]: unknown }) => Promise<StepResult>;

/**
 * A live page. Selectors are CSS, or `text=…` for visible text, a label or a
 * placeholder. Steps that fail throw a `HeadlessChickenError`.
 */
export class Page {
  /** Where the page is after the last step. */
  url = "about:blank";
  readonly #act: Act;
  readonly #end: () => Promise<unknown>;
  #open = true;

  constructor(act: Act, end: () => Promise<unknown>) {
    this.#act = act;
    this.#end = end;
  }

  async #do(action: string, fields: object = {}): Promise<StepResult> {
    const result = await this.#act({ action, ...fields });
    if (result.url) this.url = result.url;
    if (result.error) throw new HeadlessChickenError(result.error.code, result.error.message);
    return result;
  }

  goto(url: string, options: WaitOptions = {}): Promise<StepResult> {
    return this.#do("goto", { url, ...options });
  }
  back(): Promise<StepResult> {
    return this.#do("back");
  }
  click(selector: string): Promise<StepResult> {
    return this.#do("click", { selector });
  }
  hover(selector: string): Promise<StepResult> {
    return this.#do("hover", { selector });
  }
  /** Types after what the field already has. */
  type(selector: string, text: string): Promise<StepResult> {
    return this.#do("type", { selector, text });
  }
  /** Replaces what the field has. */
  fill(selector: string, text: string): Promise<StepResult> {
    return this.#do("fill", { selector, text });
  }
  /** Chooses an option by its value or text. */
  select(selector: string, value: string): Promise<StepResult> {
    return this.#do("select", { selector, value });
  }
  check(selector: string): Promise<StepResult> {
    return this.#do("check", { selector });
  }
  uncheck(selector: string): Promise<StepResult> {
    return this.#do("uncheck", { selector });
  }
  /** Presses a key such as `Enter`, on an element or the focused one. */
  press(key: string, selector?: string): Promise<StepResult> {
    return this.#do("press", selector === undefined ? { key } : { key, selector });
  }
  submit(selector: string): Promise<StepResult> {
    return this.#do("submit", { selector });
  }
  scroll(): Promise<StepResult> {
    return this.#do("scroll");
  }
  /** Keeps the page running until a selector matches, or for some time. */
  wait(options: Pick<WaitOptions, "waitFor" | "waitMs">): Promise<StepResult> {
    return this.#do("wait", options);
  }
  /** Runs JavaScript in the page and returns its value. */
  async eval<T = unknown>(script: string): Promise<T> {
    return (await this.#do("eval", { script })).value as T;
  }
  /** Reads data from the page as it is now. */
  async extract(what: Extract): Promise<Extracted> {
    const result = await this.#do("extract", what);
    return { ...result, matches: result.matches ?? {} };
  }
  /** What a visitor can click or fill in. */
  async snapshot(): Promise<SnapshotElement[]> {
    return (await this.#do("snapshot")).elements ?? [];
  }
  async screenshot(options: ScreenshotOptions = {}): Promise<Buffer> {
    return Buffer.from((await this.#do("screenshot", options)).png_base64 ?? "", "base64");
  }

  async close(): Promise<void> {
    if (!this.#open) return;
    this.#open = false;
    await this.#end();
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }
}
