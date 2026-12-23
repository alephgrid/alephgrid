// Text on a coloured cell: whatever fill a rule or a person chose, in either theme, its text
// keeps a contrast of at least 4.5:1.

type Rgb = [number, number, number];
interface Colour { rgb: Rgb; alpha: number }

const LIMIT = 4.5;
const INKS = ["#111315", "#EDEEEF", "#000000", "#FFFFFF"];

const probe = document.createElement("canvas").getContext("2d");
const parsed = new Map<string, Colour | null>();
const chosen = new Map<string, string>();

/** A CSS colour's parts, or null when it is not one. The canvas reads every notation. */
function parse(css: string): Colour | null {
  let out = parsed.get(css);
  if (out !== undefined) return out;
  out = null;
  if (probe) {
    // An unknown colour leaves `fillStyle` as it was, so two different starts tell it apart.
    probe.fillStyle = "#000000"; probe.fillStyle = css;
    const a = probe.fillStyle;
    probe.fillStyle = "#FFFFFF"; probe.fillStyle = css;
    if (probe.fillStyle === a) {
      const hex = /^#(..)(..)(..)$/.exec(a), rgba = /^rgba?\((\d+), (\d+), (\d+)(?:, ([\d.]+))?\)$/.exec(a);
      if (hex) out = { rgb: [parseInt(hex[1], 16), parseInt(hex[2], 16), parseInt(hex[3], 16)], alpha: 1 };
      else if (rgba) out = { rgb: [Number(rgba[1]), Number(rgba[2]), Number(rgba[3])], alpha: Number(rgba[4] ?? 1) };
    }
  }
  if (parsed.size > 500) parsed.clear();
  parsed.set(css, out);
  return out;
}

/** The red, green and blue of a CSS colour, or null when it is not one. */
export const parseColor = (css: string): Rgb | null => parse(css)?.rgb ?? null;

function luminance(c: Rgb): number {
  const [r, g, b] = c.map((v) => { const s = v / 255; return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function ratio(a: Rgb, b: Rgb): number {
  const x = luminance(a), y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}

const mix = (a: Rgb, b: Rgb, t: number): Rgb => [0, 1, 2].map((i) => Math.round(a[i] + (b[i] - a[i]) * t)) as Rgb;

/** The colour to write with where `wanted` was asked for, on `fill` over the sheet's `base`:
 *  `wanted` itself when it reads there. A grey or black gives way to dark or light ink; a
 *  colour keeps its hue and only gets darker or lighter, as little as needed. */
export function readable(wanted: string, fill: string | undefined, base: string): string {
  const key = `${wanted}|${fill ?? ""}|${base}`;
  const known = chosen.get(key);
  if (known) return known;
  const text = parse(wanted), under = parse(base), over = fill ? parse(fill) : null;
  let out = wanted;
  if (text && under) {
    const back = over ? mix(under.rgb, over.rgb, over.alpha) : under.rgb;
    if (ratio(mix(back, text.rgb, text.alpha), back) < LIMIT) {
      const inks = INKS.map((css) => ({ css, rgb: parse(css)!.rgb })).map((i) => ({ ...i, ratio: ratio(i.rgb, back) }));
      // The softer pair first; pure black or white only on a middle tone that needs it.
      const best = (a: typeof inks) => (a[0].ratio >= a[1].ratio ? a[0] : a[1]);
      const soft = best(inks.slice(0, 2)), ink = soft.ratio >= LIMIT ? soft : best(inks.slice(2));
      out = ink.css;
      if (Math.max(...text.rgb) - Math.min(...text.rgb) > 24) {
        for (let t = 0.1; t < 1; t += 0.1) {
          const c = mix(text.rgb, ink.rgb, t);
          if (ratio(c, back) >= LIMIT) { out = `rgb(${c.join(", ")})`; break; }
        }
      }
    }
  }
  if (chosen.size > 2000) chosen.clear();
  chosen.set(key, out);
  return out;
}

/** Whether a colour is nearer to white than to black. */
export function isLight(css: string): boolean {
  const c = parse(css);
  return !c || luminance(c.rgb) > 0.18;
}
