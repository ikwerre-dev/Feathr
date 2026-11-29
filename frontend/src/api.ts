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
  timings: { fetch_ms: number; parse_ms: number; extract_ms: number; total_ms: number };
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

export interface Extract {
  selectors: string[];
  links?: boolean;
  text?: boolean;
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

export const api = {
  health: () => call<{ status: string; version: string }>("GET", "/health"),
  open: (url: string, extract: Extract) => call<PageReport>("POST", "/v1/open", { url, ...extract }),
  batch: (urls: string[], extract: Extract) =>
    call<BatchResponse>("POST", "/v1/batch", { urls, ...extract }),
  storePlan: (signature: Signature, plan: unknown) =>
    call<void>("POST", "/v1/plans", { signature, plan }),
};
