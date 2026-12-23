// Regenerates the raster icons from public/favicon.svg. The OpenGraph card is
// scripts/og.html, see scripts/make-og.mjs. Run from site/: node scripts/make-icons.mjs
import sharp from 'sharp';
import { readFileSync } from 'node:fs';

const icon = readFileSync(new URL('../public/favicon.svg', import.meta.url));

const out = (name) => new URL(`../public/${name}`, import.meta.url).pathname;

for (const [name, size] of [
  ['app-icon-192.png', 192],
  ['app-icon-512.png', 512],
  ['apple-touch-icon.png', 180],
  ['favicon-32.png', 32],
]) {
  await sharp(icon, { density: 300 }).resize(size, size).png().toFile(out(name));
  console.log('wrote', name);
}
