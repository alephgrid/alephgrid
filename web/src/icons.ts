// Line icons drawn for Alephgrid. Each is decorative (aria-hidden); the control that holds it
// carries the accessible name. The shell's icons are on a 16-unit grid (shell/icons16.ts), the
// others on a 24-unit one; both are drawn with a 1.5 px line whatever their size.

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
  lock: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>',
  lockOpen: '<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 0 1 7.6-1.7"/>',
  arrowUp: '<path d="M12 19V5"/><path d="m6 11 6-6 6 6"/>',
  arrowDown: '<path d="M12 5v14"/><path d="m6 13 6 6 6-6"/>',
  arrowLeft: '<path d="M19 12H5"/><path d="m11 6-6 6 6 6"/>',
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
