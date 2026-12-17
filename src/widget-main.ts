// SnagCraft — floating quick-capture widget.
//
// Two states in one frameless, transparent window:
//
//   COMPACT    a 50x114 glass bookmark ("flärp") — no logo: a small unfold
//              chevron at the top (hover or click to open, drag to move), a
//              breathing accent spine, and the two compact-mode buttons under
//              it: Screenshot (full screen) and Record. 62x124 of screen.
//              While a recording runs, the spine breathes RED instead.
//   EXPANDED   the full pill: drag grip + Full + Region + Rec + fold + close.
//              Rec is the red record button; mid-take it becomes Stop.
//
// Hover (or click) on the head expands it; leaving the widget collapses it after
// ~1.2s, as does the fold control. An expanded widget also folds back on its
// own after 4s of pointer stillness (activity over the pill restarts the
// count), so a hover never leaves the pill parked over the desktop. A capture
// always folds it back first.
//
// WINDOW PLUMBING IS DONE IN RUST, on purpose.
// The `default` capability is scoped to `windows: ["main"]` (see
// src-tauri/capabilities/default.json), so every `plugin:window|*` command is
// rejected from this webview with "not allowed by ACL" — that is exactly why
// `getCurrentWindow().startDragging()` never moved the widget, and why
// `data-tauri-drag-region` (which invokes the same `plugin:window|start_dragging`)
// did not either. Application commands are not ACL-gated, so all window calls
// travel through `widget_capture`, whose `mode` the backend dispatches:
//
//   invoke('widget_capture', { mode: 'full'     })  capture the whole screen
//   invoke('widget_capture', { mode: 'region'   })  pick a region
//   invoke('widget_capture', { mode: 'record'   })  start a screen recording
//   invoke('widget_capture', { mode: 'stop-record' })  end the running take
//   invoke('widget_capture', { mode: 'move'     })  native interactive move (drag)
//   invoke('widget_capture', { mode: 'expand'   })  grow the window to the pill
//   invoke('widget_capture', { mode: 'collapse' })  shrink the window to the tab
//   invoke('close_widget')                          hide this window
//
// The `data-tauri-drag-region` attributes are still set on the tab and the pill
// so the native path takes over unchanged if the widget is ever added to the
// capability; today the mousedown handler below is what actually moves it.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./widget.css";

const THEME_KEY = "snagcraft:theme";
const DRAG_ATTR = "data-tauri-drag-region";

/** Idle time before an expanded widget folds back into its tab. */
const COLLAPSE_DELAY = 1200;
/** Pointer stillness on the EXPANDED widget before it folds back on its own
 *  (rostad: "kollapsa efter 3–5 sekunder"). Any pointer activity over the pill
 *  restarts the count, so aiming for a button never folds it mid-reach. */
const HOVER_COLLAPSE_DELAY = 4000;
/** Minimum gap between pointermove timer restarts (events fire at 60–125Hz). */
const ACTIVITY_THROTTLE = 250;
/** Must stay >= the pill's fade-out in widget.css (220ms opacity) before the
 *  window shrinks — a slower motion needs a little longer to clear the glass. */
const FOLD_MS = 240;
/** Hover right after folding must not immediately re-expand (pointer is still
 *  sitting on the tab when the window snaps back). Long enough to cover the
 *  flärp's delayed fade-in (90ms delay + 300ms opacity). */
const HOVER_GUARD = 520;
/** Safety net: a native drag that ends with the pointer outside the window
 *  delivers no further pointer events — clear the drag flag anyway after this
 *  long so idle collapsing always resumes. */
const MOVE_WATCHDOG = 10000;

type Theme = "light" | "dark";
type CaptureMode = "full" | "region";
type WidgetMode = CaptureMode | "record" | "stop-record" | "move" | "expand" | "collapse";

/* ------------------------------------------------------------------ theme */

function readTheme(): Theme {
  try {
    return localStorage.getItem(THEME_KEY) === "light" ? "light" : "dark";
  } catch {
    return "dark";
  }
}

function applyTheme(theme: Theme): void {
  document.documentElement.dataset.theme = theme;
  document.documentElement.style.colorScheme = theme;
}

/* ------------------------------------------------------------------ icons */

const svg = (body: string): string =>
  `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" ` +
  `stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${body}</svg>`;

// Unfold: the flärp's head — a lone chevron pointing out of the tab. Click (or
// hover) it to open the pill. Mirrors ICON_FOLD, which folds the pill back.
const ICON_UNFOLD = svg(`<path d="M9 5.5L15.5 12 9 18.5"/>`);

/** The accent spine shared by tab and pill (see widget.css). Pure decoration:
 *  pointer-events:none, so the surface underneath stays the drag handle. */
function spine(): HTMLSpanElement {
  const el = document.createElement("span");
  el.className = "w-spine";
  el.setAttribute("aria-hidden", "true");
  return el;
}

const ICON_FULL = svg(
  `<rect x="2.5" y="4" width="19" height="12.5" rx="1.8"/>` +
    `<path d="M8.5 20.5h7"/><path d="M12 16.5v4"/>`
);

const ICON_REGION = svg(
  `<path d="M6.5 2.5v15a2 2 0 0 0 2 2h13"/>` +
    `<path d="M2.5 6.5h15a2 2 0 0 1 2 2v13"/>`
);

// Record: the classic filled dot; Stop: the filled square. Both render in the
// record red via .w-btn--rec (widget.css).
const ICON_REC =
  `<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">` +
  `<circle cx="12" cy="12" r="7" fill="currentColor"/></svg>`;
const ICON_STOP =
  `<svg viewBox="0 0 24 24" aria-hidden="true" focusable="false">` +
  `<rect x="6.5" y="6.5" width="11" height="11" rx="1.5" fill="currentColor"/></svg>`;

// Fold: the pill retreats back into its tab. A double chevron reads as
// "collapse"; the old arrow-with-tail read as "back/undo".
const ICON_FOLD = svg(`<path d="M11.5 5.5L5 12l6.5 6.5"/><path d="M18.5 5.5L12 12l6.5 6.5"/>`);

const ICON_CLOSE = svg(`<path d="M6.5 6.5l11 11"/><path d="M17.5 6.5l-11 11"/>`);

/* ------------------------------------------------------------------- build */

function button(opts: {
  id: string;
  label: string;
  icon: string;
  tip: string;
  variant?: "ghost";
}): HTMLButtonElement {
  const el = document.createElement("button");
  el.type = "button";
  el.id = opts.id;
  el.className = opts.variant === "ghost" ? "w-btn w-btn--ghost" : "w-btn";
  el.title = opts.tip;
  el.setAttribute("aria-label", opts.tip);

  const glyph = document.createElement("span");
  glyph.className = "w-icon";
  glyph.innerHTML = opts.icon;

  const text = document.createElement("span");
  text.className = "w-label";
  text.textContent = opts.label;

  el.append(glyph, text);
  return el;
}

/** Icon-only button for the compact flärp (Screenshot, Record). */
function iconButton(opts: { id: string; icon: string; tip: string }): HTMLButtonElement {
  const el = document.createElement("button");
  el.type = "button";
  el.id = opts.id;
  el.className = "w-tq";
  el.title = opts.tip;
  el.setAttribute("aria-label", opts.tip);

  const glyph = document.createElement("span");
  glyph.className = "w-icon";
  glyph.innerHTML = opts.icon;

  el.append(glyph);
  return el;
}

/** One channel to the backend. Never throws: a failed move or resize must not
 *  take the widget down with it. */
async function send(mode: WidgetMode): Promise<void> {
  try {
    await invoke("widget_capture", { mode });
  } catch (err) {
    console.warn(`[widget] widget_capture(${mode}) failed`, err);
  }
}

function mount(): void {
  const host = document.getElementById("widget");
  if (!host) return;
  const root: HTMLElement = host;

  root.classList.add("w-widget");
  root.dataset.state = "collapsed";
  root.setAttribute("role", "toolbar");
  root.setAttribute("aria-label", "SnagCraft quick capture");

  /* ------------------------------------------------------------- the tab */

  // The tab IS the drag region: it is the only thing on screen when the widget
  // is folded, so it has to move the window. Its HEAD is a small unfold chevron
  // (hover or click it) while the two compact buttons underneath stay ordinary
  // button targets — a press on one never drags and never unfolds the pill.
  const tab = document.createElement("div");
  tab.className = "w-tab";
  tab.setAttribute(DRAG_ATTR, "");
  tab.setAttribute("role", "group");
  tab.setAttribute("aria-label", "SnagCraft quick capture");
  tab.title = "Drag to move";

  const head = document.createElement("div");
  head.className = "w-tab__head";
  head.setAttribute(DRAG_ATTR, "");
  head.setAttribute("role", "button");
  head.tabIndex = 0;
  head.setAttribute("aria-expanded", "false");
  head.setAttribute("aria-label", "Expand SnagCraft capture");
  head.title = "Drag to move · click or hover to open";

  const glyph = document.createElement("span");
  glyph.className = "w-tab__glyph";
  glyph.innerHTML = ICON_UNFOLD;
  head.append(glyph);

  const quickShot = iconButton({
    id: "w-quick-shot",
    icon: ICON_FULL,
    tip: "Screenshot — full screen (F)",
  });
  const quickRec = iconButton({
    id: "w-quick-rec",
    icon: ICON_REC,
    tip: "Record the screen (V)",
  });
  quickRec.classList.add("w-tq--rec");

  const quick = document.createElement("div");
  quick.className = "w-tab__quick";
  quick.append(quickShot, quickRec);

  tab.append(spine(), head, quick);

  /* ------------------------------------------------------------ the pill */

  const bar = document.createElement("div");
  bar.className = "w-bar";
  // The pill's own background drags the window too, so the whole bar is a
  // handle and not just the 20px grip. Buttons are not drag regions.
  bar.setAttribute(DRAG_ATTR, "");
  bar.setAttribute("inert", "");

  const grip = document.createElement("div");
  grip.className = "w-grip";
  grip.setAttribute(DRAG_ATTR, "");
  grip.setAttribute("title", "Drag to move");
  grip.setAttribute("aria-hidden", "true");
  const dots = document.createElement("span");
  dots.className = "w-grip__grid";
  for (let i = 0; i < 6; i += 1) {
    const dot = document.createElement("i");
    dot.className = "w-grip__dot";
    dots.append(dot);
  }
  grip.append(dots);

  const full = button({
    id: "w-full",
    label: "Full",
    icon: ICON_FULL,
    tip: "Capture full screen (F)",
  });

  const region = button({
    id: "w-region",
    label: "Region",
    icon: ICON_REGION,
    tip: "Capture a region (R)",
  });

  const rec = button({
    id: "w-rec",
    label: "Rec",
    icon: ICON_REC,
    tip: "Record the screen (V)",
  });
  rec.classList.add("w-btn--rec");

  const sep = document.createElement("span");
  sep.className = "w-sep";
  sep.setAttribute("aria-hidden", "true");

  const fold = button({
    id: "w-fold",
    label: "",
    icon: ICON_FOLD,
    tip: "Fold into the tab",
    variant: "ghost",
  });
  fold.classList.add("w-btn--fold");

  const close = button({
    id: "w-close",
    label: "",
    icon: ICON_CLOSE,
    tip: "Close widget (Esc)",
    variant: "ghost",
  });
  close.classList.add("w-btn--close");

  bar.append(spine(), grip, full, region, rec, sep, fold, close);
  root.append(tab, bar);

  /* -------------------------------------------------- collapse / expand */

  let expanded = false;
  let hovering = false;
  let collapseTimer = 0;
  let hoverCollapseTimer = 0;
  let foldedAt = 0;
  let gen = 0;
  /** Native interactive move in progress: the compositor owns the pointer and
   *  the webview sees no activity — never fold mid-drag. */
  let moving = false;
  let moveWatchdog = 0;
  let lastActivity = 0;
  /** Mirrored from the backend's recording-state broadcast (see below). */
  let recLive = false;

  function clearTimers(): void {
    if (collapseTimer) {
      window.clearTimeout(collapseTimer);
      collapseTimer = 0;
    }
    if (hoverCollapseTimer) {
      window.clearTimeout(hoverCollapseTimer);
      hoverCollapseTimer = 0;
    }
  }

  /** Fold back after HOVER_COLLAPSE_DELAY of pointer stillness, even while the
   *  pointer rests on the pill. Activity (move/press/enter) restarts it; a live
   *  recording, keyboard focus inside the pill, or a drag keep it open. */
  function scheduleHoverCollapse(): void {
    if (hoverCollapseTimer) {
      window.clearTimeout(hoverCollapseTimer);
      hoverCollapseTimer = 0;
    }
    if (!expanded || recLive) return;
    hoverCollapseTimer = window.setTimeout(() => {
      hoverCollapseTimer = 0;
      if (!expanded || recLive) return;
      if (moving) {
        // Drag outlived the count — check again instead of folding mid-move.
        scheduleHoverCollapse();
        return;
      }
      if (bar.contains(document.activeElement)) return;
      collapse();
    }, HOVER_COLLAPSE_DELAY);
  }

  async function expand(): Promise<void> {
    clearTimers();
    if (expanded) return;
    const mine = ++gen;
    expanded = true;
    // Grow the window BEFORE the pill is painted: a 292px pill inside a 62px
    // window would be clipped for as long as the resize takes to land.
    await send("expand");
    if (gen !== mine || !expanded) return;
    root.dataset.state = "expanded";
    head.setAttribute("aria-expanded", "true");
    tab.setAttribute("inert", "");
    bar.removeAttribute("inert");
    scheduleHoverCollapse();
  }

  function collapse(): void {
    clearTimers();
    if (!expanded) return;
    gen += 1;
    expanded = false;
    root.dataset.state = "collapsed";
    head.setAttribute("aria-expanded", "false");
    tab.removeAttribute("inert");
    bar.setAttribute("inert", "");
    foldedAt = performance.now();
    // Shrink only after the pill has faded out, so it is never cut in half by
    // the window edge mid-transition.
    window.setTimeout(() => {
      if (!expanded) void send("collapse");
    }, FOLD_MS);
  }

  function collapseIfIdle(): void {
    if (!expanded) return;
    if (hovering) return;
    if (moving) {
      // A native drag is running; re-check when it ends.
      scheduleCollapse();
      return;
    }
    // Keyboard focus inside the pill (Tab + Enter) keeps it open.
    if (bar.contains(document.activeElement)) return;
    collapse();
  }

  function scheduleCollapse(): void {
    clearTimers();
    if (!expanded) return;
    collapseTimer = window.setTimeout(() => {
      collapseTimer = 0;
      collapseIfIdle();
    }, COLLAPSE_DELAY);
  }

  /* -------------------------------------------------------------- hover */

  // Leaving the whole window (not just the tab) starts the idle timer.
  document.documentElement.addEventListener("pointerenter", () => {
    hovering = true;
    moving = false;
    clearTimers();
    scheduleHoverCollapse();
  });
  document.documentElement.addEventListener("pointerleave", () => {
    hovering = false;
    scheduleCollapse();
  });
  // Activity over the pill restarts the stillness count, so the widget never
  // folds while the pointer is actively moving/aiming — only when it rests.
  document.documentElement.addEventListener("pointermove", () => {
    moving = false;
    if (!expanded) return;
    const now = performance.now();
    if (now - lastActivity < ACTIVITY_THROTTLE) return;
    lastActivity = now;
    scheduleHoverCollapse();
  });
  document.documentElement.addEventListener("pointerdown", () => {
    moving = false;
    lastActivity = performance.now();
    scheduleHoverCollapse();
  });

  head.addEventListener("pointerenter", () => {
    // Only the unicorn head unfolds on hover — the two compact buttons under
    // it must be reachable without the pill springing open first.
    if (performance.now() - foldedAt < HOVER_GUARD) return;
    void expand();
  });
  head.addEventListener("click", () => void expand());
  head.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault();
      void expand();
    }
  });

  /* --------------------------------------------------------------- drag */

  // Capture phase, so this runs before Tauri's own drag-region listener. That
  // listener calls `plugin:window|start_dragging` (denied here by the ACL, see
  // the header) and turns a double click into a maximise — neither is wanted.
  // Stopping the event keeps the move entirely in our hands.
  function onPress(ev: MouseEvent): void {
    if (ev.button !== 0) return;
    const target = ev.target instanceof Element ? ev.target : null;
    if (!target) return;
    if (!target.closest(`[${DRAG_ATTR}]`)) return;
    // Buttons must stay buttons: pressing one never moves the window.
    if (target.closest("button, a, input, select, textarea, [data-no-drag]")) return;

    ev.preventDefault();
    ev.stopPropagation();
    // Second click of a double click: already moving (or just finished).
    if (ev.detail > 1) return;
    // The compositor grabs the pointer for the interactive move: no pointer
    // events reach this webview until it ends. Block idle collapsing for the
    // duration; the next enter/move/down clears the flag, and a watchdog
    // covers a drag that ends with the pointer outside the window.
    moving = true;
    if (moveWatchdog) window.clearTimeout(moveWatchdog);
    moveWatchdog = window.setTimeout(() => {
      moveWatchdog = 0;
      moving = false;
      collapseIfIdle();
    }, MOVE_WATCHDOG);
    void send("move");
  }
  document.addEventListener("mousedown", onPress, true);

  /* ------------------------------------------------------------- wiring */

  // A short debounce kept as a timestamp, not a timer: the widget window is
  // small and often unfocused, and background throttling would otherwise leave
  // a boolean stuck "busy" and swallow the next click.
  let busyUntil = 0;

  function flash(el: HTMLButtonElement): void {
    if (typeof el.animate !== "function") return;
    // Record buttons flash in their own red, everything else in the accent.
    const isRec =
      el.classList.contains("w-btn--rec") || el.classList.contains("w-tq--rec");
    el.animate(
      [
        {
          transform: "scale(0.94)",
          backgroundColor: isRec ? "rgba(229, 72, 77, 0.30)" : "var(--accent-press)",
        },
        {
          transform: "scale(1)",
          backgroundColor: isRec ? "rgba(229, 72, 77, 0.16)" : "var(--accent-soft)",
        },
        { transform: "scale(1)", backgroundColor: "transparent" },
      ],
      { duration: 380, easing: "ease-out" }
    );
  }

  async function capture(mode: CaptureMode, el: HTMLButtonElement): Promise<void> {
    const now = performance.now();
    if (now < busyUntil) return;
    busyUntil = now + 400;

    flash(el);
    // Fold first: the backend hides the window, and it must come back as a tab.
    collapse();
    try {
      await invoke("widget_capture", { mode });
    } catch (err) {
      console.warn("[widget] widget_capture failed", err);
    }
  }

  async function closeWidget(): Promise<void> {
    try {
      await invoke("close_widget");
    } catch (err) {
      console.warn("[widget] close_widget failed", err);
    }
  }

  full.addEventListener("click", () => void capture("full", full));
  region.addEventListener("click", () => void capture("region", region));
  fold.addEventListener("click", () => collapse());
  close.addEventListener("click", () => void closeWidget());
  // The compact flärp's two buttons — same actions as Full / Rec in the pill,
  // one click from the folded widget without unfolding it.
  quickShot.addEventListener("click", () => void capture("full", quickShot));
  quickRec.addEventListener("click", () => void toggleRec(quickRec));

  /* ------------------------------------------------------------- recording */

  // The backend broadcasts `recording-state` to every window; the widget mirrors
  // it so a take started elsewhere (main window, hotkey) still turns the flärp's
  // spine red and flips both Rec buttons into Stop.
  function paintRecButton(el: HTMLButtonElement): void {
    const icon = el.querySelector<HTMLElement>(".w-icon");
    const label = el.querySelector<HTMLElement>(".w-label");
    if (icon) icon.innerHTML = recLive ? ICON_STOP : ICON_REC;
    if (label) label.textContent = recLive ? "Stop" : "Rec";
    el.classList.toggle("is-live", recLive);
    el.title = recLive ? "Stop the recording (V)" : "Record the screen (V)";
    el.setAttribute("aria-label", el.title);
    el.setAttribute("aria-pressed", String(recLive));
  }

  function paintRec(): void {
    root.dataset.recording = recLive ? "true" : "false";
    paintRecButton(rec);
    paintRecButton(quickRec);
  }

  async function toggleRec(el: HTMLButtonElement = rec): Promise<void> {
    const now = performance.now();
    if (now < busyUntil) return;
    busyUntil = now + 400;
    flash(el);
    if (recLive) {
      // Stop keeps the widget on screen — the user opened it mid-take on purpose.
      await send("stop-record");
      return;
    }
    // Start folds + hides the widget (Rust) so it never lands in the video.
    collapse();
    await send("record");
  }

  rec.addEventListener("click", () => void toggleRec(rec));
  void listen<{ recording?: boolean }>("recording-state", (ev) => {
    recLive = ev.payload?.recording === true;
    paintRec();
    // A live take owns the pill (Stop/Pause must stay reachable); when it
    // ends, the normal stillness count resumes.
    if (recLive) {
      if (hoverCollapseTimer) {
        window.clearTimeout(hoverCollapseTimer);
        hoverCollapseTimer = 0;
      }
    } else {
      scheduleHoverCollapse();
    }
  }).catch(() => {
    /* plain browser or an older backend without the recorder */
  });
  paintRec();

  document.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      void closeWidget();
      return;
    }
    if (ev.metaKey || ev.ctrlKey || ev.altKey) return;

    const key = ev.key.toLowerCase();
    if (key === "f") {
      ev.preventDefault();
      void capture("full", expanded ? full : quickShot);
    } else if (key === "r") {
      ev.preventDefault();
      void capture("region", expanded ? region : quickShot);
    } else if (key === "v") {
      ev.preventDefault();
      void toggleRec(expanded ? rec : quickRec);
    }
  });

  // The window is hidden on capture and re-shown with the tab size by Rust
  // (`show_widget`); coming back with focus means an idle widget.
  window.addEventListener("focus", () => {
    if (performance.now() - foldedAt < HOVER_GUARD) return;
    collapseIfIdle();
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) collapseIfIdle();
  });

  // Keep the widget in step when the app flips the theme while it is open.
  window.addEventListener("storage", (ev) => {
    if (ev.key === THEME_KEY) applyTheme(readTheme());
  });
}

applyTheme(readTheme());
if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", mount, { once: true });
} else {
  mount();
}