// Line icons drawn for Alephgrid. Each is decorative (aria-hidden); the control that holds it
// carries the accessible name. The shell's icons are on a 16-unit grid (shell/icons16.ts), the
// others on a 24-unit one; both are drawn with a 1.5 px line whatever their size.

import { isNumericKind } from "./format";
import type { Kind } from "./protocol";
import { PATHS_16 } from "./shell/icons16";

const PATHS_24 = {
  home: '<path d="m3 11 9-7 9 7"/><path d="M5 10v10h14V10"/>',
  review: '<path d="M6 3h9l4 4v14H6z"/><path d="m9 14 2.5 2.5L16 12"/>',
  star: '<path d="m12 3 2.8 5.6 6.2.9-4.5 4.3 1.1 6.2L12 17l-5.6 3 1.1-6.2L3 9.5l6.2-.9z"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  dashboard: '<rect x="3" y="3" width="8" height="8" rx="1.5"/><rect x="13" y="3" width="8" height="5" rx="1.5"/><rect x="13" y="10" width="8" height="11" rx="1.5"/><rect x="3" y="13" width="8" height="8" rx="1.5"/>',
  sliders: '<path d="M4 6h9M17 6h3M4 12h3M11 12h9M4 18h12M20 18h0"/><circle cx="15" cy="6" r="2"/><circle cx="9" cy="12" r="2"/><circle cx="18" cy="18" r="2"/>',
  maximize: '<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>',
  restore: '<path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5"/>',
  query: '<path d="M8 6h12M8 12h12M8 18h8"/><path d="m3 5 2 1-2 1M3 11l2 1-2 1"/>',
  minus: '<path d="M5 12h14"/>',
  key: '<circle cx="8" cy="15" r="4"/><path d="m11 12 8-8M16 7l3 3M14 9l2 2"/>',
  pick: '<path d="M9 4H4v5M15 4h5v5M9 20H4v-5"/><path d="m12 12 8 3-3.5 1.5L15 20z"/>',
  lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
  lockOpen: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 7.6-1.7"/>',
  arrowUp: '<path d="M12 19V5"/><path d="m6 11 6-6 6 6"/>',
  arrowDown: '<path d="M12 5v14"/><path d="m6 13 6 6 6-6"/>',
  arrowLeft: '<path d="M19 12H5"/><path d="m11 6-6 6 6 6"/>',
  arrowRight: '<path d="M5 12h14"/><path d="m13 6 6 6-6 6"/>',
  arrowUpRight: '<path d="M7 17 17 7"/><path d="M9 7h8v8"/>',
  arrowDownRight: '<path d="m7 7 10 10"/><path d="M17 9v8H9"/>',
  flag: '<path d="M6 21V4"/><path d="M6 4.5c4-2 7 2 12 0v9c-5 2-8-2-12 0"/>',
  checkCircle: '<circle cx="12" cy="12" r="9"/><path d="m8 12.5 2.75 2.75L16 9.5"/>',
  crossCircle: '<circle cx="12" cy="12" r="9"/><path d="m9 9 6 6M15 9l-6 6"/>',
  heart: '<path d="M12 20S4 15 4 9.2A4.2 4.2 0 0 1 12 7a4.2 4.2 0 0 1 8 2.2C20 15 12 20 12 20z"/>',
  person: '<circle cx="12" cy="8" r="4"/><path d="M4.5 20a7.5 7.5 0 0 1 15 0"/>',
  people: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 19.5a6.5 6.5 0 0 1 13 0"/><path d="M15.5 4.8a3.5 3.5 0 0 1 0 6.4M18 13.8a6.5 6.5 0 0 1 3.5 5.7"/>',
  mail: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m4 7 8 6 8-6"/>',
  phone: '<path d="M6.5 3.5H9L10.5 8 8.5 9.5a11 11 0 0 0 6 6l1.5-2 4.5 1.5v2.5a2.5 2.5 0 0 1-2.5 2.5A14.5 14.5 0 0 1 3.5 6a2.5 2.5 0 0 1 3-2.5z"/>',
  calendar: '<rect x="4" y="5" width="16" height="15" rx="2"/><path d="M4 10h16M8 3v4M16 3v4"/>',
  coins: '<ellipse cx="12" cy="6.5" rx="7" ry="3"/><path d="M5 6.5v5.5c0 1.7 3.100 3 7 3s7-1.3 7-3V6.5M5 12v5.5c0 1.7 3.100 3 7 3s7-1.3 7-3V12"/>',
  bankCard: '<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M3 10h18M7 15h3"/>',
  cart: '<path d="M3 4h2.5l2 11h10.5l2-8H6.200"/><circle cx="9" cy="19" r="1.5"/><circle cx="17" cy="19" r="1.5"/>',
  bank: '<path d="m3 9 9-5 9 5z"/><path d="M6 9v8M10 9v8M14 9v8M18 9v8M3 20h18"/>',
  box: '<path d="m12 3 8 4.5v9L12 21l-8-4.5v-9z"/><path d="m4 7.5 8 4.5 8-4.5M12 12v9"/>',
  truck: '<path d="M3 6h11v10H3zM14 10h4l3 3v3h-7z"/><circle cx="7.5" cy="17.5" r="2"/><circle cx="17" cy="17.5" r="2"/>',
} as const;

export type IconName = keyof typeof PATHS_24 | keyof typeof PATHS_16;
const STROKE = 1.5;

export function icon(name: IconName, size = 16): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const path = name in PATHS_16 ? PATHS_16[name as keyof typeof PATHS_16] : PATHS_24[name as keyof typeof PATHS_24];
  const units = name in PATHS_16 ? 16 : 24;
  svg.setAttribute("viewBox", `0 0 ${units} ${units}`);
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", String((STROKE * units) / size));
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("focusable", "false");
  svg.classList.add("icon");
  svg.innerHTML = path;
  return svg;
}

const KINDS = {
  text: '<path d="M3.5 5.5v-2h9v2M8 3.5v9M6 12.5h4"/>',
  number: '<path d="M6.75 3 5.25 13M10.75 3 9.25 13M3.5 6h9.25M3.25 10h9.25"/>',
  date: '<rect x="2.75" y="3.25" width="10.5" height="10" rx="2"/><path d="M2.75 6.75h10.5M5.5 2v2.5M10.5 2v2.5"/>',
  bool: '<rect x="2.75" y="2.75" width="10.5" height="10.5" rx="2"/><path d="m5.5 8.25 1.75 1.75 3.25-3.75"/>',
};
/** What a column holds, as its heading in the grid shows it. */
export function kindIcon(kind: string, size = 14): SVGSVGElement {
  const svg = icon("file", size);
  svg.innerHTML = KINDS[kind === "date" || kind === "datetime" || kind === "time" ? "date" : kind === "bool" || kind === "boolean" ? "bool" : isNumericKind(kind as Kind) ? "number" : "text"];
  return svg;
}

/** Original angular A mark. Theme colors follow the app's explicit theme. */
export function brandMark(size = 22): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 64 64");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add("brand-mark");
  svg.innerHTML = '<g class="brand-mark-strokes"><path d="M4 56 28 8h13L18 51q-3 5-8 5Z"/><path d="m43 12-7 13 13 26q3 5 8 5h5Z"/><path d="m28 40-5 9h19l-5-9Z"/></g>';
  return svg;
}
