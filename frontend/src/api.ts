// Typed client for the Feathr HTTP API.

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
  full_page: boolean;
  js: boolean;
}

/** How long a page runs before Feathr reads it. */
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
  constructor(public readonly code: string, message: string) {
    super(message);
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  let res: Response;
  try {
    res = await fetch(`/api${path}`, {
      method,
      headers: body ? { "content-type": "application/json" } : undefined,
      body: body ? JSON.stringify(body) : undefined,
    });
  } catch {
    throw new ApiError("unreachable", "Cannot reach the Feathr API. Is `feathr serve` running?");
  }
  if (res.status === 204) return undefined as T;
  const data = await res.json().catch(() => null);
  if (!res.ok) {
    const err = data?.error as ApiErrorBody | undefined;
    throw new ApiError(err?.code ?? `http_${res.status}`, err?.message ?? res.statusText);
  }
  return data as T;
}

async function screenshot(url: string, options: ScreenshotRequest): Promise<{ image: Blob; meta: ScreenshotMeta }> {
  let res: Response;
  try {
    res = await fetch("/api/v1/screenshot", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ url, ...options }),
    });
  } catch {
    throw new ApiError("unreachable", "Cannot reach the Feathr API. Is `feathr serve` running?");
  }
  if (!res.ok) {
    const data = await res.json().catch(() => null);
    throw new ApiError(data?.error?.code ?? `http_${res.status}`, data?.error?.message ?? res.statusText);
  }
  const meta = JSON.parse(res.headers.get("x-feathr-screenshot") ?? "{}") as ScreenshotMeta;
  return { image: await res.blob(), meta };
}

export const api = {
  screenshot,
  health: () => call<{ status: string; version: string }>("GET", "/health"),
  open: (url: string, extract: Extract) => call<PageReport>("POST", "/v1/open", { url, ...extract }),
  batch: (urls: string[], extract: Extract) =>
    call<BatchResponse>("POST", "/v1/batch", { urls, ...extract }),
  run: (url: string, steps: Step[], wait: WaitOptions) =>
    call<RunResponse>("POST", "/v1/run", { url, steps, ...wait }),
  storePlan: (signature: Signature, plan: unknown) =>
    call<void>("POST", "/v1/plans", { signature, plan }),
};
