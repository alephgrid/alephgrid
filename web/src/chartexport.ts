// A chart as a picture: SVG that stands on its own (its styles written into it, its font inside),
// and PNG at twice the size. Used by "Copy as image", the downloads, and whoever draws charts
// outside the grid.

import { paintChart, type ChartData, type ChartOptions, type ChartType } from "./charts";
import { el } from "./ui";

/** What the drawing takes from the stylesheet. */
const STYLES = ["fill", "fill-opacity", "stroke", "stroke-width", "stroke-dasharray", "stroke-opacity", "stroke-linecap", "stroke-linejoin", "opacity", "paint-order", "font-family", "font-size", "font-weight", "font-variant-numeric", "shape-rendering"];

let font: Promise<string> | null = null;
/** The interface font as text, so that the picture reads the same elsewhere. */
function fontData(): Promise<string> {
  return font ??= (async () => {
    const bytes = new Uint8Array(await (await fetch("/fonts/Geist-Variable.woff2")).arrayBuffer());
    let text = "";
    for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(text);
  })().catch(() => { font = null; return ""; });
}

/** The chart drawn on its own, as SVG text, or null when there is nothing to draw. Colours are
 *  those of the theme in use, or of paper with `paper`. */
export async function chartSvg(data: ChartData, kind: ChartType, size: { width: number; height: number }, options?: ChartOptions, paper = false): Promise<string | null> {
  const body = el("div", { class: "sheet-chart-body" });
  // Laid out for its styles, out of sight.
  const stage = el("div", { class: `sheet-chart chart-stage${paper ? " print-paper" : ""}`, "aria-hidden": "true", inert: true, style: `width:${size.width}px;height:${size.height}px` }, body);
  document.body.append(stage);
  try {
    if (!paintChart(body, data, kind, { ...size, pad: 16, heading: true, options })) return null;
    const from = body.querySelector("svg")!, to = from.cloneNode(true) as SVGSVGElement;
    const drawn = from.querySelectorAll<SVGElement>("*"), copies = to.querySelectorAll<SVGElement>("*");
    drawn.forEach((node, i) => {
      const css = getComputedStyle(node), copy = copies[i];
      if (node.closest("clipPath")) return;
      for (const name of STYLES) {
        const v = css.getPropertyValue(name);
        // A pattern's address is relative to the page: keep the one that was written.
        if (v && !(name === "fill" && node.getAttribute("fill")?.startsWith("url("))) copy.setAttribute(name, v);
      }
      copy.removeAttribute("class");
      copy.removeAttribute("style");
    });
    to.querySelectorAll("style").forEach((s) => s.remove());
    to.removeAttribute("class");
    to.setAttribute("xmlns", "http://www.w3.org/2000/svg");
    const text = to.querySelector("title") ? null : document.createElementNS("http://www.w3.org/2000/svg", "title");
    const back = document.createElementNS("http://www.w3.org/2000/svg", "rect");
    for (const [k, v] of Object.entries({ width: size.width, height: size.height, fill: getComputedStyle(stage).backgroundColor })) back.setAttribute(k, String(v));
    to.prepend(back);
    const face = await fontData();
    if (face) {
      const family = getComputedStyle(from).fontFamily.split(",")[0].trim().replace(/["']/g, "");
      const style = document.createElementNS("http://www.w3.org/2000/svg", "style");
      style.textContent = `@font-face{font-family:"${family}";font-weight:100 900;src:url(data:font/woff2;base64,${face}) format("woff2")}`;
      to.prepend(style);
    }
    if (text) { text.textContent = to.getAttribute("aria-label") ?? data.title ?? "Chart"; to.prepend(text); }
    return new XMLSerializer().serializeToString(to);
  } finally { stage.remove(); }
}

/** SVG text as a PNG, at twice its size so that it stays sharp. */
export async function pngOf(svg: string, size: { width: number; height: number }): Promise<Blob> {
  const url = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml" }));
  try {
    const img = new Image();
    img.src = url;
    await img.decode();
    const canvas = el("canvas", { width: size.width * 2, height: size.height * 2 });
    canvas.getContext("2d")!.drawImage(img, 0, 0, canvas.width, canvas.height);
    return await new Promise<Blob>((done, fail) => canvas.toBlob((b) => (b ? done(b) : fail(new Error("This browser could not make the picture"))), "image/png"));
  } finally { URL.revokeObjectURL(url); }
}

/** Save something the page made as a file. */
export function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob), a = el("a", { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

/** A chart's title as a file name. On Windows `CON.png` is a device, so `_` stands before such a name. */
export const fileName = (title: string, ending: string): string => {
  const name = title.replace(/[\\/:*?"<>|\u0000-\u001f]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 80) || "Chart";
  return `${/^(con|nul|aux|prn|conin\$|conout\$|(com|lpt)[1-9¹²³]) *(\.|$)/i.test(name) ? "_" : ""}${name}.${ending}`;
};
