// Chicken noises for the landing page, cut from one small sound file.
// Browsers keep a page silent until the visitor clicks, taps or presses a
// key, so sound starts on the first of those unless it was muted before.

/** [start, duration] in seconds within chicken-sounds.mp3. */
const CLIPS = {
  crow: [0.1, 2.66],
  squawk: [2.91, 1.42],
  cackle: [4.48, 3.18],
  flutter: [7.81, 2.03],
  cluck1: [9.99, 0.155],
  cluck2: [10.295, 0.155],
  cluck3: [10.6, 0.155],
  cluck4: [10.905, 0.145],
} as const;
type Clip = keyof typeof CLIPS;
export type Cue = "crow" | "squawk" | "cackle" | "flutter" | "cluck" | "bukbuk" | "gearUp" | "gearDown" | "hatch" | "tuck";

const KEY = "headless-chicken:muted";
let muted = false;
try {
  muted = localStorage.getItem(KEY) === "1";
} catch {
  // Storage can be blocked; the choice then lasts for this visit.
}

let ctx: AudioContext | undefined;
let out: GainNode;
let clips: AudioBuffer | undefined;
let long: GainNode | undefined;
let turn = 0;
let button: HTMLButtonElement;

const audible = () => !muted && ctx?.state === "running";

function render() {
  const on = audible();
  button.dataset.on = String(on);
  button.setAttribute("aria-label", on ? "Mute sound" : "Turn sound on");
  button.title = on ? "Mute" : "Turn sound on";
}

async function start() {
  if (!ctx) {
    ctx = new AudioContext();
    out = ctx.createGain();
    out.gain.value = 0.55;
    out.connect(ctx.destination);
    ctx.addEventListener("statechange", render);
    const context = ctx;
    fetch("/chicken-sounds.mp3")
      .then((r) => r.arrayBuffer())
      .then((data) => context.decodeAudioData(data))
      .then((buffer) => {
        clips = buffer;
        play("bukbuk"); // so it is clear that sound is on
      })
      .catch(() => {}); // the page is fine without sound
  }
  await ctx.resume();
  render();
}

function clip(name: Clip, volume: number, delay = 0, rate = 1) {
  if (!ctx || !clips) return;
  const [from, length] = CLIPS[name];
  const at = ctx.currentTime + delay;
  const source = ctx.createBufferSource();
  const gain = ctx.createGain();
  source.buffer = clips;
  source.playbackRate.value = rate;
  gain.gain.value = volume;
  source.connect(gain).connect(out);
  source.start(at, from, length);
  if (length < 1) return;
  // One long call at a time: a new one fades the last one out.
  long?.gain.setTargetAtTime(0, at, 0.05);
  long = gain;
}

function cluck(delay = 0) {
  const name = (["cluck1", "cluck3", "cluck2", "cluck4"] as const)[turn++ % 4];
  clip(name, 0.6, delay, 0.94 + Math.random() * 0.14);
}

/** A short synthesized note, sliding from one pitch to another. */
function note(type: OscillatorType, from: number, to: number, delay: number, length: number, volume: number) {
  if (!ctx) return;
  const at = ctx.currentTime + delay;
  const osc = ctx.createOscillator();
  const gain = ctx.createGain();
  osc.type = type;
  osc.frequency.setValueAtTime(from, at);
  osc.frequency.exponentialRampToValueAtTime(to, at + length);
  gain.gain.setValueAtTime(volume, at);
  gain.gain.exponentialRampToValueAtTime(0.001, at + length);
  osc.connect(gain).connect(out);
  osc.start(at);
  osc.stop(at + length);
}

/** The Rust gear: a pop, a few ratchet ticks and a small metal ring. */
function gear(up: boolean) {
  note("sine", up ? 190 : 560, up ? 560 : 170, 0, 0.12, 0.6);
  for (let i = 0; i < 4; i++) note("square", 1500, 900, 0.1 + i * 0.05, 0.02, 0.1);
  if (!up) return;
  note("triangle", 2093, 2080, 0.31, 0.5, 0.22);
  note("sine", 3322, 3310, 0.31, 0.35, 0.1);
}

export function play(cue: Cue) {
  if (!audible() || document.hidden) return;
  switch (cue) {
    case "crow": return clip("crow", 0.75);
    case "squawk": return clip("squawk", 0.75);
    case "cackle": return clip("cackle", 0.7);
    case "flutter": return clip("flutter", 0.6);
    case "cluck": return cluck();
    case "bukbuk": cluck(); return cluck(0.2);
    case "gearUp": return gear(true);
    case "gearDown": return gear(false);
    case "hatch": note("sine", 190, 620, 0, 0.12, 0.6); return cluck(0.13);
    case "tuck": return note("sine", 560, 170, 0, 0.12, 0.5);
  }
}

/** Wires up the sound button and the first-gesture unlock. */
export function initSound(el: HTMLButtonElement) {
  button = el;
  render();
  // The button calls for attention until it is used, or was turned off before.
  button.dataset.used = String(muted);
  button.addEventListener("click", () => {
    button.dataset.used = "true";
    muted = audible();
    try {
      localStorage.setItem(KEY, muted ? "1" : "0");
    } catch {
      // See above.
    }
    if (muted) void ctx?.suspend().then(render);
    else void start();
  });
  const unlock = (e: Event) => {
    if (button.contains(e.target as Node)) return; // the button decides itself
    if (!muted && !audible()) void start();
  };
  for (const type of ["click", "touchend", "keydown"]) addEventListener(type, unlock, { passive: true });
}
