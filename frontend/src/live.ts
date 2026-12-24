// The browser window that shows a page live, one picture per tick. Used by
// the landing page and the demo.

import { api, ApiError } from "./api";
import { h } from "./dom";

interface Options {
  interval: () => number;
  /** Longest one viewing lasts, in milliseconds. */
  duration: number;
  onError?: (err: ApiError) => void;
}

/** Wires up a `.window` form; `start` and `stop` drive it from outside. */
export function initLive(form: HTMLFormElement, options: Options) {
  const $ = <T extends Element>(sel: string) => form.querySelector(sel) as T;
  const input = $<HTMLInputElement>("input");
  const button = $<HTMLButtonElement>("button");
  const screen = $<HTMLElement>(".screen");
  const image = $<HTMLImageElement>("img");
  const say = $<HTMLElement>(".say");
  const title = $<HTMLElement>(".window-foot b");
  const when = $<HTMLElement>(".when");
  const beat = $<HTMLElement>(".beat");
  let watching: AbortController | null = null;
  let shown = "";

  const tell = (text: string) => say.replaceChildren(...(text ? [h("span", {}, text)] : []));

  function stop() {
    watching?.abort();
  }

  async function start(url = input.value.trim()) {
    stop();
    const mine = (watching = new AbortController());
    input.value = url;
    button.textContent = "Stop";
    button.dataset.live = "true";
    screen.classList.add("waiting");
    title.textContent = url;
    when.textContent = "";
    tell("Opening the page…");
    let frames = 0;
    let usedUp = false;
    try {
      const pictures = api.stream(url, { interval_ms: options.interval(), duration_ms: options.duration }, mine.signal);
      for await (const { png, info, left } of pictures) {
        frames += 1;
        if (info.changed) {
          const next = URL.createObjectURL(png);
          image.src = next;
          image.alt = `Live picture of ${info.title ?? info.url}`;
          await image.decode().catch(() => {});
          if (shown) URL.revokeObjectURL(shown);
          shown = next;
        }
        if (mine.signal.aborted) return;
        screen.classList.remove("waiting");
        beat.classList.add("on");
        tell("");
        title.textContent = info.title ?? info.url;
        when.textContent =
          left === undefined ? `Live for ${Math.round(info.at_ms / 1000)} s` : `${Math.ceil(left)} s left today`;
        usedUp = left !== undefined && left <= options.interval() / 1000 + 1;
      }
      if (usedUp) tell("That was today's live time. Come back tomorrow!");
    } catch (err) {
      if (mine.signal.aborted) return;
      const problem = err instanceof ApiError ? err : new ApiError("unknown", String(err));
      tell(problem.message);
      options.onError?.(problem);
    } finally {
      // A newer viewing may have taken over the window already.
      if (watching === mine) {
        watching = null;
        button.textContent = "Watch";
        button.dataset.live = "false";
        beat.classList.remove("on");
        screen.classList.remove("waiting");
        if (frames) when.textContent = "Stopped";
        if (mine.signal.aborted) tell("");
      }
    }
  }

  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (watching) stop();
    else void start();
  });
  return { start, stop, isOn: () => watching !== null };
}
