import { $, DELAY, OPT, OVERLAY, PAGE, PLAIN_BG, canvas, optOn, uiScale, applyScale, state } from "./core.js";
import { env } from "./env.js";
/** @typedef {import("../../types/stream").Player} Player */
import { layerOn, setLayer, setOverkill, overkillOn } from "./layers.js";
import { viewCentre, frameMap, toScreen, screenOffset } from "../map/view.js";

// A resize (or hiding the events) only refits the whole-map framing; auto zoom glides to it.
const refit = () => {
  applyScale();
  if (state.framed) frameMap(true);
};
addEventListener("resize", refit);
// An element on another site changes size without the window.
if (env.component) new ResizeObserver(refit).observe(env.el);
// A press that moves less than this is a click (to follow a player), not a drag.
const DRAG_PX = 4,
  // A click follows the nearest player within this (at the 1080p size).
  PICK_PX = 18,
  // How much one wheel step (deltaY 100) zooms: e^(-0.15).
  WHEEL_ZOOM = 0.0015;
// Fingers closer together than this, in pixels, do not zoom: the ratio of so small a gap jumps about.
const MIN_PINCH_PX = 10;
/** @typedef {{ x: number; y: number }} Point */
/** @type {Map<number, Point>} What is pressed on the map (the mouse, or fingers), each where it is. */
const pressed = new Map();
/** @type {{ x: number; y: number; cx: number; cy: number; moved: boolean } | null} */
let drag = null;
/** A drag of the view from where it is now. @param {Point} at @param {boolean} moved */
const dragFrom = (at, moved) => ({ x: at.x, y: at.y, cx: state.view.cx, cy: state.view.cy, moved });
// The middle of the first two fingers, and how far apart they are.
function pinch() {
  const [a, b] = [...pressed.values()];
  return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2, gap: Math.hypot(a.x - b.x, a.y - b.y) };
}
// One press drags the view, or is a click if it hardly moves; two fingers pinch it.
canvas.addEventListener("pointerdown", e => {
  if (state.locked) return;
  // A first press starts afresh: a press whose end never came must not make this one a pinch.
  if (e.isPrimary) pressed.clear();
  pressed.set(e.pointerId, { x: e.clientX, y: e.clientY });
  drag = pressed.size === 1 ? dragFrom(e, false) : null;
  if (pressed.size === 2) byHand();
});
for (const type of ["pointerup", "pointercancel"])
  window.addEventListener(type, e => {
    const { clientX, clientY, pointerId } = /** @type {PointerEvent} */ (e);
    if (!pressed.delete(pointerId)) return;
    if (drag && !drag.moved && type === "pointerup") followAt(clientX, clientY);
    // The finger left of a pinch drags on.
    const [left] = pressed.values();
    drag = left ? dragFrom(left, true) : null;
  });
window.addEventListener("pointermove", e => {
  const at = pressed.get(e.pointerId);
  if (!at) return;
  const was = pressed.size > 1 ? pinch() : null;
  [at.x, at.y] = [e.clientX, e.clientY];
  if (was) return pinched(was, pinch());
  if (!drag) return;
  if (!drag.moved && Math.hypot(at.x - drag.x, at.y - drag.y) < DRAG_PX) return;
  if (!drag.moved) {
    drag.moved = true;
    byHand();
  }
  const [dx, dy] = screenOffset(at.x - drag.x, at.y - drag.y, state.view.scale);
  state.view.cx = drag.cx - dx;
  state.view.cy = drag.cy - dy;
  state.handMoved = performance.now();
});
// The viewer takes the view: it follows no player and no longer zooms by itself.
function byHand() {
  setFollow(null);
  setAutoZoom(false);
}
// Two fingers moved: the view goes along with their middle, and zooms as they part or close.
/** @param {ReturnType<typeof pinch>} was @param {ReturnType<typeof pinch>} is */
function pinched(was, is) {
  const [dx, dy] = screenOffset(is.x - was.x, is.y - was.y, state.view.scale);
  state.view.cx -= dx;
  state.view.cy -= dy;
  state.handMoved = performance.now();
  if (Math.min(was.gap, is.gap) >= MIN_PINCH_PX) zoomAt(is.x, is.y, is.gap / was.gap);
}
// Zooms the view by `factor`, the world point under x, y (in the window) staying under it.
/** @param {number} x @param {number} y @param {number} factor */
function zoomAt(x, y, factor) {
  const r = canvas.getBoundingClientRect(),
    v = state.view;
  const mx = x - r.left - r.width / 2,
    my = y - r.top - r.height / 2;
  const [ax, ay] = screenOffset(mx, my, v.scale),
    wx = v.cx + ax,
    wy = v.cy + ay;
  v.scale *= factor;
  state.handMoved = performance.now();
  const [bx, by] = screenOffset(mx, my, v.scale);
  v.cx = wx - bx;
  v.cy = wy - by;
  // No further out than the whole map, framed as at the start.
  const full = state.full;
  if (full && v.scale <= full.scale) Object.assign(v, { scale: full.scale, ...viewCentre(full, full.scale) });
}
// Turns a display class (nohud, noscore) on the viewer's element on or off, and saves the choice.
/** @param {string} cls */
function toggle(cls) {
  const on = env.el.classList.toggle(cls);
  try {
    if (env.storage) localStorage.setItem(cls, on ? "1" : "0");
  } catch {}
  dispatchEvent(new Event("resize"));
}
/** @param {string} id */
function toggleExclusive(id) {
  const other = $(id === "help" ? "settings" : "help");
  other.hidden = true;
  $(id).hidden = !$(id).hidden;
}
// Hold Tab for the scoreboard, as in TF2.
/** @param {boolean} on */
function showBoard(on) {
  if (OVERLAY || $("board").hidden === !on) return;
  $("board").hidden = !on;
  state.lastPanel = 0;
}
env.keys.addEventListener("keyup", e => {
  if (e.key === "Tab") showBoard(false);
});
env.keys.addEventListener("blur", () => showBoard(false));
// Tab is the scoreboard's for a viewer using the pointer. It moves focus, as on any page, for one
// using the keyboard: nobody clicked or moved the pointer a little way here since they last tabbed.
// Shift and Tab always moves focus.
let pointing = false;
// How far the pointer went since the last Tab; a nudge of the mouse is not pointing.
let travelled = 0;
/** @type {{x: number, y: number} | null} */
let at = null;
env.keys.addEventListener("pointerdown", () => (pointing = true));
env.keys.addEventListener("pointermove", e => {
  const ev = /** @type {PointerEvent} */ (e);
  if (at) travelled += Math.hypot(ev.clientX - at.x, ev.clientY - at.y);
  at = { x: ev.clientX, y: ev.clientY };
  if (travelled >= 24) pointing = true;
});
/** @param {KeyboardEvent} e */
function tabMovesFocus(e) {
  return OVERLAY || e.shiftKey || !pointing;
}
// What each key does (Tab is held, so it is handled on its own).
const KEYS = {
  Escape() {
    if (!state.locked) setFollow(null);
    $("help").hidden = true;
    $("settings").hidden = true;
  },
  "?": () => toggleExclusive("help"),
  k() {
    if (!OVERLAY) toggleExclusive("settings");
  },
  x() {
    if (!OVERLAY) setOverkill(!overkillOn());
  },
  j() {
    if (!OVERLAY) setLayer("jumps", !layerOn("jumps"));
  },
  l() {
    if (!OVERLAY) setLayer("loadout", !layerOn("loadout"));
  },
  h: () => toggle("nohud"),
  s: () => toggle("noscore"),
  e: () => setSidebar(env.el.classList.contains("noside")),
  g() {
    if (!$("bgtoggle").hidden)
      /** @type {HTMLButtonElement} */ (env.root.querySelector("#bgtoggle button[data-bg]:not(.on)")).click();
  },
  o() {
    if (!env.component)
      location.replace(
        OVERLAY
          ? PAGE.replace(/overlay\/?$/, "") + DELAY
          : PAGE.replace(/(index\.html)?$/, "overlay") + (DELAY && "/" + DELAY),
      );
  },
};
env.keys.addEventListener("keydown", e => {
  if (
    e.ctrlKey ||
    e.metaKey ||
    e.altKey ||
    /** @type {Element} */ (e.composedPath()[0]).closest?.("input:not([type=checkbox]), textarea")
  )
    return;
  if (e.key === "Tab") {
    if (tabMovesFocus(e)) {
      pointing = false;
      travelled = 0;
      at = null;
      return;
    }
    e.preventDefault();
    showBoard(true);
    return;
  }
  if (Object.hasOwn(KEYS, e.key)) KEYS[/** @type {keyof typeof KEYS} */ (e.key)]();
});
for (const cls of ["nohud", "noscore"]) {
  try {
    if (!OVERLAY && env.storage && localStorage.getItem(cls) === "1") env.el.classList.add(cls);
  } catch {}
}
// The address beats the saved choice for this visit, without changing it. The overlay's
// scoreboard is off unless asked for (renderScoreboard).
if (!OVERLAY) env.el.classList.toggle("noscore", !optOn("score", !env.el.classList.contains("noscore")));

/** @param {boolean} on */
export function setAutoZoom(on) {
  if (OVERLAY || state.autoZoom === on) return;
  state.autoZoom = on;
  state.camTarget = null;
  state.cam = null;
  $("autozoom").hidden = on;
}

// Click a dot on the map or a card in the HUD to keep that player centred.
/** @param {number | null} id */
export function setFollow(id) {
  state.follow = id != null && id !== state.follow ? id : null;
  const p = state.lastPlayers.find(x => x.id === state.follow);
  $("follow").hidden = !p;
  if (p) $("follow-name").textContent = p.name;
  state.lastPanel = 0;
}
/** @param {number} cx @param {number} cy */
function followAt(cx, cy) {
  const id = dotAt(cx, cy);
  if (id != null) setFollow(id);
}
// The living player whose dot is under the pointer at cx, cy, if one is.
/** @param {number} cx @param {number} cy @returns {number | null} */
function dotAt(cx, cy) {
  const r = canvas.getBoundingClientRect();
  /** @type {Player | null} */
  let best = null,
    bestD = PICK_PX * uiScale();
  for (const p of state.lastPlayers) {
    if (!p.alive) continue;
    const [x, y] = toScreen(p.pos[0], p.pos[1]);
    const d = Math.hypot(x - (cx - r.left), y - (cy - r.top));
    if (d < bestD) {
      best = p;
      bestD = d;
    }
  }
  return best?.id ?? null;
}
// The player under the pointer at cx, cy over `target`: a HUD card, a name in the events or
// chat, or a dot on the map.
/** @param {number} cx @param {number} cy @param {Element | null} target @returns {number | null} */
export function playerAt(cx, cy, target) {
  const named = /** @type {HTMLElement | null} */ (target?.closest?.(".card[data-id], .who[data-id]") ?? null);
  if (named) return Number(named.dataset.id);
  return target === canvas ? dotAt(cx, cy) : null;
}
for (const id of ["hud-blue", "hud-red"]) {
  $(id).addEventListener("click", e => {
    const c = /** @type {HTMLElement} */ (/** @type {Element} */ (e.target).closest(".card"));
    if (c && !state.locked) setFollow(Number(c.dataset.id));
  });
}
$("follow-stop").addEventListener("click", () => state.locked || setFollow(null));
$("settingstoggle").addEventListener("click", () => toggleExclusive("settings"));
$("settings").addEventListener("change", e => {
  const box = /** @type {HTMLInputElement} */ (e.target),
    id = box.dataset.layer;
  if (id === "*") setOverkill(box.checked);
  else if (id) setLayer(id, box.checked);
});

$("helptoggle").addEventListener("click", () => toggleExclusive("help"));
$("autozoom").addEventListener("click", () => state.locked || setAutoZoom(true));
$("feed").addEventListener("click", e => {
  const who = /** @type {HTMLElement} */ (/** @type {Element} */ (e.target).closest(".who[data-id]"));
  const id = Number(who?.dataset.id);
  if (!OVERLAY && !state.locked && Number.isFinite(id) && id !== state.follow) setFollow(id);
});

/** @param {boolean} show */
function setSidebar(show) {
  env.el.classList.toggle("noside", !show);
  $("sidetoggle").textContent = show ? "›" : "‹";
  $("sidetoggle").title = show ? "Hide events and chat (e)" : "Show events and chat (e)";
  try {
    if (env.storage) localStorage.setItem("sidebar", show ? "1" : "0");
  } catch {}
  dispatchEvent(new Event("resize"));
}
$("sidetoggle").addEventListener("click", () => setSidebar(env.el.classList.contains("noside")));
try {
  if (!OVERLAY && env.storage && localStorage.getItem("sidebar") === "0") setSidebar(false);
} catch {}
// side=0: no events and chat beside the map, for a site that shows its own.
if (OPT.get("side") === "0") env.el.classList.add("noside");
for (const b of /** @type {NodeListOf<HTMLButtonElement>} */ (env.root.querySelectorAll("#bgtoggle button[data-bg]"))) {
  b.addEventListener("click", () => {
    state.bg = b.dataset.bg ?? state.bg;
    for (const o of env.root.querySelectorAll("#bgtoggle button[data-bg]")) o.classList.toggle("on", o === b);
  });
  if (b.dataset.bg === (PLAIN_BG ? "geometry" : OPT.get("bg"))) b.click();
}
canvas.addEventListener(
  "wheel",
  e => {
    e.preventDefault();
    if (state.locked) return;
    setAutoZoom(false);
    zoomAt(e.clientX, e.clientY, Math.exp(-e.deltaY * WHEEL_ZOOM));
  },
  { passive: false },
);
