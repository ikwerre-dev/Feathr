// Typed client for the Headless Chicken HTTP API.

export interface ElementData {
  tag: string;
  text: string;
  attrs: Record<string, string>;
}

export interface Signature {
  structure: string;
  content: string;
  simhash: string;
}

export interface PlanMatch {
  structure: string;
  similarity: number;
  exact: boolean;
  plan: unknown;
}

export interface PageReport {
  url: string;
  final_url: string;
  status: number;
  title: string | null;
  signature: Signature;
  element_count: number;
  bytes: number;
  matches: Record<string, ElementData[]>;
  links?: { text: string; href: string }[];
  text?: string;
  plan?: PlanMatch;
  js?: JsReport;
  timings: { fetch_ms: number; parse_ms: number; js_ms: number; extract_ms: number; total_ms: number };
}

export interface JsReport {
  scripts_run: number;
  scripts_skipped: number;
  timers_run: number;
  errors: string[];
  console: { level: string; text: string }[];
  timed_out: boolean;
  elapsed_ms: number;
}

export interface ScreenshotMeta {
  url: string;
  final_url: string;
  status: number;
  title: string | null;
  width: number;
  height: number;
  bytes: number;
  resources_loaded: number;
  resources_failed: number;
  timings: Record<string, number>;
}

export interface ScreenshotRequest extends WaitOptions {
  width: number;
  height: number;
  scale: number;
  zoom: number;
  mobile: boolean;
  full_page: boolean;
  js: boolean;
}

/** How long a page runs before Headless Chicken reads it. */
export interface WaitOptions {
  wait_for?: string;
  wait_until?: "load" | "idle";
  wait_ms?: number;
}

/** One automation step, tagged by `action` (see the README's table). */
export type Step = { action: string } & Record<string, unknown>;

export interface SnapshotElement {
  selector: string;
  tag: string;
  role: string;
  text: string;
  href?: string;
  name?: string;
}

export interface StepResult {
  action: string;
  ok: boolean;
  error?: ApiErrorBody;
  url: string;
  title?: string;
  navigated?: boolean;
  status?: number;
  found?: boolean;
  value?: unknown;
  matches?: Record<string, ElementData[]>;
  links?: { text: string; href: string }[];
  text?: string;
  elements?: SnapshotElement[];
  screenshot?: { width: number; height: number; bytes: number };
  png_base64?: string;
  js_errors?: string[];
  elapsed_ms: number;
}

export interface RunResponse {
  ok: boolean;
  url: string;
  title?: string;
  steps: StepResult[];
  total_ms: number;
}

export interface ApiErrorBody {
  code: string;
  message: string;
}

export interface BatchResponse {
  results: { url: string; report?: PageReport; error?: ApiErrorBody }[];
  ok: number;
  failed: number;
  total_ms: number;
}

export interface Extract extends WaitOptions {
  selectors: string[];
  links?: boolean;
  text?: boolean;
  js?: boolean;
}

export class ApiError extends Error {
  /** `retryAfter`: seconds until the server takes requests again. */
  constructor(public readonly code: string, message: string, public readonly retryAfter = 0) {
    super(message);
  }
}

/** What is left of this visitor's request budget. */
export interface Budget {
  left: number;
  limit: number;
}
let onBudget: (budget: Budget) => void = () => {};
export function watchBudget(listener: (budget: Budget) => void) {
  onBudget = listener;
}

/** Sends a request; anything but success becomes an `ApiError`. */
async function send(method: string, path: string, body?: unknown, signal?: AbortSignal, accept?: string): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(`/api${path}`, {
      method,
      headers: { ...(body ? { "content-type": "application/json" } : {}), ...(accept ? { accept } : {}) },
      body: body ? JSON.stringify(body) : undefined,
      signal,
    });
  } catch {
    if (signal?.aborted) throw signal.reason;
    throw new ApiError("unreachable", OFFLINE);
  }
  const limit = Number(res.headers.get("x-ratelimit-limit"));
  if (limit) onBudget({ limit, left: Number(res.headers.get("x-ratelimit-remaining")) });
  if (res.ok) return res;
  const err = (await res.json().catch(() => null))?.error as ApiErrorBody | undefined;
  // The proxy in front answers 502 or 504 itself when the API is down.
  if (!err && res.status >= 502) throw new ApiError("unreachable", OFFLINE);
  throw new ApiError(err?.code ?? `http_${res.status}`, err?.message ?? res.statusText, Number(res.headers.get("retry-after")));
}
const OFFLINE = "The chicken is asleep: the API is not running.";

async function call<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const res = await send(method, path, body, signal);
  return (res.status === 204 ? undefined : await res.json()) as T;
}

/** What the server is doing with the page right now. */
export type Stage = "loading" | "running" | "drawing";
type Line<T> = { stage?: Stage; result?: T; error?: ApiErrorBody };

/** Like `call`, for answers that arrive line by line: progress, then the result. */
async function follow<T>(path: string, body: unknown, signal: AbortSignal, onStage: (stage: Stage) => void): Promise<T> {
  const res = await send("POST", path, body, signal, "application/x-ndjson");
  const reader = res.body!.getReader();
  const decoder = new TextDecoder();
  let text = "";
  for (;;) {
    const { value, done } = await reader.read().catch(() => {
      if (signal.aborted) throw signal.reason;
      throw new ApiError("unreachable", "The connection was lost.");
    });
    text += decoder.decode(value, { stream: !done });
    const lines = text.split("\n");
    text = lines.pop()!;
    for (const line of lines) {
      const { stage, result, error } = JSON.parse(line) as Line<T>;
      if (stage) onStage(stage);
      if (error) throw new ApiError(error.code, error.message);
      if (result !== undefined) return result;
    }
    if (done) throw new ApiError("unreachable", "The connection was lost.");
  }
}

async function screenshot(
  url: string,
  options: ScreenshotRequest,
  signal: AbortSignal,
  onStage: (stage: Stage) => void,
): Promise<{ image: Blob; meta: ScreenshotMeta }> {
  type Shot = { screenshot: ScreenshotMeta; png_base64: string };
  const { screenshot: meta, png_base64 } = await follow<Shot>("/v1/screenshot", { url, ...options }, signal, onStage);
  const bytes = Uint8Array.from(atob(png_base64), (c) => c.charCodeAt(0));
  return { image: new Blob([bytes], { type: "image/png" }), meta };
}

export interface FrameInfo {
  number: number;
  changed: boolean;
  at_ms: number;
  url: string;
  title: string | null;
}

/** Pictures of a live page, from a `multipart/x-mixed-replace` response. */
async function* stream(
  url: string,
  options: { interval_ms: number; duration_ms: number },
  signal: AbortSignal,
): AsyncGenerator<{ png: Blob; info: FrameInfo; left?: number }> {
  const res = await send("POST", "/v1/stream", { url, ...options }, signal);
  if (!res.body) return;
  // Seconds of live view this visitor has left today, if the server limits it.
  const allowance = res.headers.has("x-live-remaining") ? Number(res.headers.get("x-live-remaining")) : undefined;
  let first: number | undefined;
  const reader = res.body.getReader();
  let buffer = new Uint8Array(0);
  // Reads until `size` bytes are buffered; false at the end of the stream.
  const fill = async (size: number) => {
    while (buffer.length < size) {
      const { value, done } = await reader.read();
      if (done) return false;
      const joined = new Uint8Array(buffer.length + value.length);
      joined.set(buffer);
      joined.set(value, buffer.length);
      buffer = joined;
    }
    return true;
  };
  for (;;) {
    let head = "";
    let end = -1;
    while (end < 0) {
      if (!(await fill(buffer.length + 1))) return;
      head = new TextDecoder("latin1").decode(buffer.subarray(0, 8192));
      end = head.indexOf("\r\n\r\n");
    }
    const field = (name: string) => new RegExp(`^${name}: (.*)$`, "m").exec(head.slice(0, end))?.[1].trim() ?? "";
    const start = end + 4;
    const size = Number(field("content-length"));
    if (!(await fill(start + size + 2))) return;
    const png = new Blob([buffer.slice(start, start + size)], { type: "image/png" });
    buffer = buffer.slice(start + size + 2);
    const info = JSON.parse(field("x-headless-chicken-frame")) as FrameInfo;
    first ??= info.at_ms;
    const left = allowance === undefined ? undefined : Math.max(0, allowance - (info.at_ms - first) / 1000);
    yield { png, info, left };
  }
}

export const api = {
  screenshot,
  stream,
  health: () => call<{ status: string; version: string }>("GET", "/health"),
  open: (url: string, extract: Extract, signal: AbortSignal, onStage: (stage: Stage) => void) =>
    follow<PageReport>("/v1/open", { url, ...extract }, signal, onStage),
  batch: (urls: string[], extract: Extract, signal: AbortSignal) =>
    call<BatchResponse>("POST", "/v1/batch", { urls, ...extract }, signal),
  run: (url: string, steps: Step[], wait: WaitOptions, signal: AbortSignal) =>
    call<RunResponse>("POST", "/v1/run", { url, steps, ...wait }, signal),
  storePlan: (signature: Signature, plan: unknown) =>
    call<void>("POST", "/v1/plans", { signature, plan }),
};
