// The guided tour (docs/DESIGN.md, "Guided tour"): on the real screens, one element at a time.
// A step leaves its element (and anything it reads with it) undimmed and outlined in cobalt,
// says in a sentence or two what it is, and asks for one action; the tour moves on when the
// action happened (a route changed, a dialog opened, the server changed a state), never on a
// timer. Informational steps have Next. Steps can span screens: away from a step's screen the
// card says where it continues and offers to go there.
//
// Nothing here blocks the page: the scrim does not take clicks, so every control (the target
// included) works as usual, and a dialog the step did not expect stays undimmed. The card is a
// non-modal dialog: focus moves into it at each step, Tab goes on to the target, Escape ends
// the tour. A polite live region reads each step. Progress is kept in this browser, so a reload
// resumes the same step; finishing or skipping ends it for good (Help > Take the tour, the
// command palette and the hub's Get started panel start it again).

import { stored, store } from "./storage";
import { el, toast } from "./ui";

export interface TourStep {
  id: string;
  /** A few words, sentence case. */
  title: string;
  /** Whether the step's screen is showing. */
  here(): boolean;
  /** Where the step happens, for the card shown elsewhere ("your workbooks"). */
  place: string;
  /** The path that opens the step's screen, when the tour can take the person there. */
  go?(): string | null;
  /** The element the step is about (and, on action steps, the one to use). */
  target?(): Element | null;
  /** More elements left undimmed, to read alongside the target. */
  also?(): (Element | null | undefined)[];
  /** One or two plain sentences. */
  text(): string;
  /** The action the step waits for ("Click Run."). Absent: informational, with Next. */
  ask?(): string | null;
  /** The action happened: the tour moves on. */
  done?(): boolean;
  /** While the screen is still loading: what the card says meanwhile. */
  waiting?(): string | null;
  /** The step does not apply here (SQL off, nothing to click): the tour moves past it. */
  skip?(): boolean;
  /** A button in the card that does the step's work; what it throws shows in the card. */
  action?: { label: string; run(): Promise<void> };
  /** The last step: Done instead of Next. */
  finish?: boolean;
}

export interface TourHost {
  navigate(path: string): void;
}

type Status = "active" | "done" | "skipped";
/** `notes`: what steps remember across screens and reloads (the sample's ids, say). */
interface Saved { status: Status; step: string; notes?: Record<string, string> }

const KEY = "alephgrid-tour";
/** Room around a highlighted element. */
const PAD = 6;
/** Gap between the target and the card. */
const GAP = 12;

function load(): Saved | null {
  try {
    const v = JSON.parse(stored(KEY) ?? "null") as Saved | null;
    return v && (v.status === "active" || v.status === "done" || v.status === "skipped") && typeof v.step === "string" ? v : null;
  } catch { return null; }
}

function visible(e: Element | null | undefined): e is Element {
  if (!e || !e.isConnected) return false;
  const r = e.getBoundingClientRect();
  if (r.width <= 0 || r.height <= 0) return false;
  return (e as HTMLElement).offsetParent !== null || getComputedStyle(e).position === "fixed";
}

const FOCUSABLE = "button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex='-1'])";

class Tour {
  private steps: TourStep[] = [];
  private host: TourHost | null = null;
  private saved: Saved | null = load();
  private root: HTMLElement | null = null;
  private svg: SVGSVGElement | null = null;
  private holes: SVGGElement | null = null;
  private rings: HTMLElement | null = null;
  private card: HTMLElement | null = null;
  private live: HTMLElement | null = null;
  private observer: MutationObserver | null = null;
  private timer = 0;
  private frame = 0;
  /** What the card shows now (redrawn only when it changes) and the step it last announced. */
  private shown = "";
  private announced = "";
  private scrolledFor = "";
  private busy = false;
  /** Why the step's action failed, shown in the card until the step changes. */
  private failure: { step: string; message: string } | null = null;
  /** The step the person went Back to: it waits for them even if its action already happened,
   *  until they use its element again. */
  private held = "";
  private readonly onViewport = () => this.schedule();
  private readonly onPress = (e: Event) => {
    if (!this.held || !this.active) return;
    const step = this.steps[this.index()];
    const t = step.here() ? step.target?.() : null;
    if (t && e.target instanceof Node && t.contains(e.target)) { this.held = ""; this.schedule(); }
  };

  /** The steps, once, from toursteps.ts. */
  define(steps: TourStep[]): void {
    this.steps = steps;
  }

  attach(host: TourHost): void {
    this.host = host;
  }

  get active(): boolean {
    return this.saved?.status === "active";
  }

  /** Never started in this browser (it may start by itself on a first visit). */
  get fresh(): boolean {
    return this.saved === null;
  }

  /** The id of the step showing now, if the tour runs. */
  get step(): string | null {
    return this.active ? this.saved!.step : null;
  }

  /** Go to a screen of the app (the way its own links do). */
  navigate(path: string): void {
    this.host?.navigate(path);
  }

  /** What a step remembered (see `remember`). */
  note(key: string): string | null {
    return this.saved?.notes?.[key] ?? null;
  }

  /** Keep `value` for later steps, in this browser. */
  remember(key: string, value: string): void {
    if (!this.saved) return;
    this.saved = { ...this.saved, notes: { ...this.saved.notes, [key]: value } };
    this.persist();
  }

  /** Start from the first step (Help > Take the tour, the palette, Get started). */
  start(): void {
    if (!this.steps.length) return;
    this.held = "";
    this.saved = { status: "active", step: this.steps[0].id };
    this.persist();
    this.announced = "";
    this.mount();
  }

  /** After a page load or a route change: resume a running tour, follow the page. */
  sync(): void {
    if (!this.active) return;
    if (!this.root) this.mount();
    else this.schedule();
  }

  /** End the tour; it does not start by itself again. */
  end(status: "done" | "skipped"): void {
    if (!this.saved) return;
    this.saved = { status, step: this.saved.step };
    this.persist();
    this.held = "";
    this.unmount();
    this.say(status === "done" ? "Tour finished." : "Tour ended. Help, Take the tour starts it again.");
  }

  private persist(): void {
    store(KEY, JSON.stringify(this.saved));
  }

  private index(): number {
    const i = this.steps.findIndex((s) => s.id === this.saved?.step);
    return i < 0 ? 0 : i;
  }

  private go(i: number): void {
    const n = Math.max(0, Math.min(this.steps.length - 1, i));
    this.saved = { ...this.saved!, status: "active", step: this.steps[n].id };
    this.persist();
    this.schedule();
  }

  next(): void {
    this.held = "";
    const i = this.index();
    if (i >= this.steps.length - 1) { this.end("done"); return; }
    this.go(i + 1);
  }

  back(): void {
    // Back past steps that do not apply here, to the last one that does.
    let i = this.index() - 1;
    while (i > 0 && this.steps[i].here() && this.steps[i].skip?.()) i--;
    this.held = this.steps[Math.max(0, i)].id;
    this.go(i);
  }

  // ------------------------------------------------------------------ drawing

  private mount(): void {
    if (this.root) { this.schedule(); return; }
    const ns = "http://www.w3.org/2000/svg";
    this.svg = document.createElementNS(ns, "svg");
    this.svg.setAttribute("class", "tour-scrim");
    this.svg.setAttribute("aria-hidden", "true");
    const defs = document.createElementNS(ns, "defs");
    const mask = document.createElementNS(ns, "mask");
    mask.setAttribute("id", "tour-mask");
    const all = document.createElementNS(ns, "rect");
    for (const [k, v] of [["x", "0"], ["y", "0"], ["width", "100%"], ["height", "100%"], ["fill", "white"]]) all.setAttribute(k, v);
    this.holes = document.createElementNS(ns, "g");
    mask.append(all, this.holes);
    defs.append(mask);
    const shade = document.createElementNS(ns, "rect");
    for (const [k, v] of [["x", "0"], ["y", "0"], ["width", "100%"], ["height", "100%"], ["mask", "url(#tour-mask)"], ["class", "tour-shade"]]) shade.setAttribute(k, v);
    this.svg.append(defs, shade);
    this.rings = el("div", { class: "tour-rings", "aria-hidden": "true" });
    this.card = el("section", { class: "tour-card", role: "dialog", "aria-modal": "false", tabindex: "-1", "aria-labelledby": "tour-title" });
    this.card.addEventListener("keydown", (e) => this.cardKey(e));
    this.live = el("div", { class: "sr-only", role: "status", "aria-live": "polite" });
    this.root = el("div", { class: "tour", "data-tour-root": "" });
    this.root.append(this.svg, this.rings, this.card, this.live);
    document.body.append(this.root);
    this.observer = new MutationObserver((records) => {
      if (records.every((r) => this.root?.contains(r.target))) return;
      this.schedule();
    });
    this.observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "hidden", "aria-selected", "disabled"] });
    window.addEventListener("scroll", this.onViewport, true);
    window.addEventListener("resize", this.onViewport);
    window.addEventListener("popstate", this.onViewport);
    document.addEventListener("pointerdown", this.onPress, true);
    // Server states (a change applied elsewhere) and attribute-only changes the observer skips.
    this.timer = window.setInterval(() => this.schedule(), 500);
    this.shown = "";
    this.schedule();
  }

  private unmount(): void {
    this.observer?.disconnect();
    this.observer = null;
    clearInterval(this.timer);
    cancelAnimationFrame(this.frame);
    // Else a tour started again would wait for a frame that never comes.
    this.frame = 0;
    window.removeEventListener("scroll", this.onViewport, true);
    window.removeEventListener("resize", this.onViewport);
    window.removeEventListener("popstate", this.onViewport);
    document.removeEventListener("pointerdown", this.onPress, true);
    // The live region stays a moment so the last announcement is read.
    const root = this.root, live = this.live;
    root?.querySelectorAll(":scope > :not([role=status])").forEach((n) => n.remove());
    if (root && live) setTimeout(() => root.remove(), 2000); else root?.remove();
    this.root = this.svg = this.holes = this.rings = this.card = this.live = null;
    this.shown = "";
  }

  private say(text: string): void {
    const live = this.live ?? document.querySelector<HTMLElement>("[data-tour-root] [role=status]");
    if (!live) return;
    live.textContent = "";
    // A fresh text node is announced even when the words repeat.
    setTimeout(() => { live.textContent = text; }, 50);
  }

  private schedule(): void {
    if (!this.root || this.frame) return;
    this.frame = requestAnimationFrame(() => { this.frame = 0; this.tick(); });
  }

  private tick(): void {
    if (!this.active || !this.root) return;
    // Move past steps that are done or do not apply, as far as the page already is.
    for (let guard = 0; guard < this.steps.length; guard++) {
      const i = this.index(), s = this.steps[i];
      // Done is checked on any screen (an action often leaves the step's screen); a step that
      // does not apply is skipped only once its screen shows.
      const done = this.held !== s.id && !!s.done?.();
      if (!done && (!s.here() || s.waiting?.())) break;
      if (done || s.skip?.()) {
        if (i >= this.steps.length - 1) { this.end("done"); return; }
        this.held = "";
        this.saved = { ...this.saved!, status: "active", step: this.steps[i + 1].id };
        this.persist();
        continue;
      }
      break;
    }
    this.render(this.steps[this.index()]);
  }

  private render(step: TourStep): void {
    const card = this.card!, i = this.index(), total = this.steps.length;
    const here = step.here();
    const waiting = here ? step.waiting?.() ?? null : null;
    const target = here && !waiting ? step.target?.() ?? null : null;
    const shownTarget = visible(target) ? target : null;
    if (shownTarget && this.scrolledFor !== step.id) {
      this.scrolledFor = step.id;
      const r = shownTarget.getBoundingClientRect();
      if (r.bottom < 0 || r.top > innerHeight || r.right < 0 || r.left > innerWidth) {
        shownTarget.scrollIntoView({ block: "center", inline: "nearest", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
      }
    }
    // A dialog the step does not point into (a password prompt, say) stays as it is.
    const top = [...document.querySelectorAll(".backdrop")].at(-1);
    const dim = !!shownTarget && (!top || top.contains(shownTarget));
    const lit = dim ? [shownTarget!, ...(step.also?.() ?? []).filter(visible)] : [];
    this.drawHoles(lit, dim);

    const text = !here ? `This step is on ${step.place}.` : waiting ?? step.text();
    const ask = here && !waiting ? step.ask?.() ?? null : null;
    const goTo = !here ? step.go?.() ?? null : null;
    const failed = this.failure?.step === step.id ? this.failure.message : null;
    const key = JSON.stringify([step.id, here, waiting, text, ask, goTo, this.busy, failed]);
    if (key !== this.shown) {
      this.shown = key;
      const btn = (label: string, cls: string, run: () => void, extra: Record<string, unknown> = {}) =>
        el("button", { class: `btn btn-small ${cls}`, type: "button", onclick: run, ...extra }, label);
      const actions: HTMLElement[] = [];
      if (!here) {
        if (goTo) actions.push(btn(`Go to ${step.place}`, "btn-primary", () => this.host?.navigate(goTo)));
      } else if (step.action && !waiting) {
        const a = step.action;
        actions.push(btn(a.label, "btn-primary", () => void this.runAction(a), this.busy ? { disabled: true, "aria-busy": "true" } : {}));
      } else if (!ask && !waiting) {
        actions.push(btn(step.finish ? "Done" : "Next", "btn-primary", () => (step.finish ? this.end("done") : this.next())));
      }
      // Drawing the card again (its screen finished loading, a count arrived) replaces its
      // buttons, and the browser drops the focus of a button that goes.
      const focused = document.activeElement;
      const held = focused !== card && card.contains(focused) ? focused!.textContent : null;
      card.replaceChildren(
        el("p", { class: "tour-progress" }, `Step ${i + 1} of ${total}`),
        el("h2", { class: "tour-title", id: "tour-title" }, step.title),
        el("p", { class: "tour-text" }, text),
        ...(ask ? [el("p", { class: "tour-ask" }, ask)] : []),
        ...(failed ? [el("p", { class: "dialog-error", role: "alert" }, failed)] : []),
        el("div", { class: "tour-actions" },
          i > 0 ? btn("Back", "btn-ghost", () => this.back()) : null,
          step.finish ? null : btn("Skip tour", "btn-ghost", () => this.end("skipped")),
          el("span", { class: "spacer" }),
          ...actions),
      );
      // Within a step, focus stays on the same button, or on the card when that button is gone
      // or disabled. A new step puts focus on the card (below).
      if (held !== null && card.dataset.step === step.id) {
        [...card.querySelectorAll("button")].find((b) => b.textContent === held)?.focus({ preventScroll: true });
        if (!card.contains(document.activeElement)) card.focus({ preventScroll: true });
      }
      card.dataset.step = step.id;
    }
    this.place(shownTarget);
    // A new step: focus moves into the card and the step is read out.
    const said = `${step.id}|${here}|${waiting ?? ""}`;
    if (said !== this.announced) {
      const fresh = !this.announced.startsWith(`${step.id}|`);
      this.announced = said;
      if (fresh && !card.contains(document.activeElement)) card.focus({ preventScroll: true });
      this.say(`Step ${i + 1} of ${total}. ${step.title}. ${text}${ask ? ` ${ask}` : ""}`);
    }
  }

  private async runAction(a: NonNullable<TourStep["action"]>): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    this.failure = null;
    this.schedule();
    try {
      await a.run();
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      this.failure = { step: this.saved?.step ?? "", message };
      toast(message, "error");
    } finally {
      this.busy = false;
      this.shown = "";
      this.schedule();
    }
  }

  /** Cut a hole in the scrim (and draw a cobalt ring) around each element. */
  private drawHoles(lit: Element[], dim: boolean): void {
    const ns = "http://www.w3.org/2000/svg";
    this.svg!.classList.toggle("on", dim);
    const rects = lit.map((e) => {
      const r = e.getBoundingClientRect();
      return { x: Math.max(0, r.left - PAD), y: Math.max(0, r.top - PAD), w: Math.min(innerWidth, r.right + PAD) - Math.max(0, r.left - PAD), h: Math.min(innerHeight, r.bottom + PAD) - Math.max(0, r.top - PAD) };
    }).filter((r) => r.w > 0 && r.h > 0);
    while (this.holes!.childElementCount > rects.length) this.holes!.lastElementChild!.remove();
    while (this.holes!.childElementCount < rects.length) {
      const h = document.createElementNS(ns, "rect");
      h.setAttribute("fill", "black");
      h.setAttribute("rx", "6");
      this.holes!.append(h);
    }
    while (this.rings!.childElementCount > rects.length) this.rings!.lastElementChild!.remove();
    while (this.rings!.childElementCount < rects.length) this.rings!.append(el("div", { class: "tour-ring" }));
    rects.forEach((r, k) => {
      const h = this.holes!.children[k];
      h.setAttribute("x", String(r.x)); h.setAttribute("y", String(r.y));
      h.setAttribute("width", String(r.w)); h.setAttribute("height", String(r.h));
      const ring = this.rings!.children[k] as HTMLElement;
      // The first element is the one to use: a solid ring; the ones read alongside, a hairline.
      ring.classList.toggle("tour-ring-read", k > 0);
      Object.assign(ring.style, { left: `${r.x}px`, top: `${r.y}px`, width: `${r.w}px`, height: `${r.h}px` });
    });
  }

  /** Put the card beside the target: below, above, right or left, else centred; at phone
   *  width it is a sheet along the bottom (or the top, when the target is low). */
  private place(target: Element | null): void {
    const card = this.card!;
    const cw = card.offsetWidth, ch = card.offsetHeight;
    const vw = innerWidth, vh = innerHeight, m = 16;
    const narrow = vw < 600;
    card.classList.toggle("tour-sheet", narrow);
    let left: number, top: number;
    if (narrow) {
      left = m;
      const r = target?.getBoundingClientRect();
      top = r && r.bottom + PAD > vh - ch - m - GAP && r.top - PAD > ch + m + GAP ? m : vh - ch - m;
    } else if (!target) {
      left = (vw - cw) / 2;
      top = Math.max(m, (vh - ch) / 3);
    } else {
      const r = target.getBoundingClientRect();
      const t = { left: r.left - PAD, top: r.top - PAD, right: r.right + PAD, bottom: r.bottom + PAD };
      const clampX = (x: number) => Math.max(m, Math.min(vw - cw - m, x));
      const clampY = (y: number) => Math.max(m, Math.min(vh - ch - m, y));
      if (vh - t.bottom >= ch + GAP + m) { left = clampX(t.left); top = t.bottom + GAP; }
      else if (t.top >= ch + GAP + m) { left = clampX(t.left); top = t.top - GAP - ch; }
      else if (vw - t.right >= cw + GAP + m) { left = t.right + GAP; top = clampY(t.top); }
      else if (t.left >= cw + GAP + m) { left = t.left - GAP - cw; top = clampY(t.top); }
      // No room beside it (a target as big as the grid): the bottom left corner, away from
      // the toasts on the right.
      else { left = m; top = clampY(vh - ch - m - 40); }
    }
    card.style.left = narrow ? "" : `${Math.round(left)}px`;
    card.style.top = `${Math.round(top)}px`;
  }

  /** Escape ends the tour; Tab moves through the card, then on to the step's element. */
  private cardKey(e: KeyboardEvent): void {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      this.end("skipped");
      return;
    }
    if (e.key !== "Tab") return;
    const step = this.steps[this.index()];
    const own = [...this.card!.querySelectorAll<HTMLElement>("button:not([disabled])")];
    const target = step.here() ? step.target?.() : null;
    const into = target && visible(target)
      ? (target.matches(FOCUSABLE) ? target as HTMLElement : target.querySelector<HTMLElement>(FOCUSABLE))
      : null;
    const order = into ? [...own, into] : own;
    if (!order.length) return;
    e.preventDefault();
    e.stopPropagation();
    const at = order.indexOf(document.activeElement as HTMLElement);
    const next = at < 0 ? (e.shiftKey ? order.length - 1 : 0) : (at + (e.shiftKey ? -1 : 1) + order.length) % order.length;
    order[next].focus();
  }
}

export const tour = new Tour();

/** Take the tour from the start (Help menu, command palette, Get started). */
export function startTour(): void {
  tour.start();
}
