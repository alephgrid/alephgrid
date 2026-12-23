// The made-up orders of the screenshots. Each record is worked out from its row number with the
// generator that made the sample file, so row 5,000,000 here is row 5,000,000 there.
export const LAST = 20000001; // header row + 20,000,000 records

const C = 0x6d2b79f5;
const rnd = (k) => {
  const s = (42 + Math.imul(k, C)) | 0;
  let t = Math.imul(s ^ (s >>> 15), 1 | s);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const cats = [['Kitchen', 0.27, 38, 0.4], ['Garden', 0.46, 54, 2.2], ['Lighting', 0.62, 72, -1.4], ['Storage', 0.76, 29, 0.4], ['Textiles', 0.89, 33, 0.4], ['Office', 1, 91, 0.4]];
const cities = ['Lisbon', 'Osaka', 'Nairobi', 'Toronto', 'Lyon', 'Austin', 'Bergen', 'Pune', 'Turin', 'Leeds', 'Quito', 'Perth'];

/** Sheet row n (2 to LAST): date, order, city, category, channel, units, price, total, paid. */
export const record = (n) => {
  const i = n - 2, k = i * 6, f = i / 2e7;
  const d = new Date(Date.UTC(2024, 0, 1 + Math.floor(1096 * (1.38 * f - 0.38 * f * f))));
  const r = rnd(k + 1), c = cats.find((x) => r < x[1]), q = rnd(k + 2);
  const units = 1 + Math.floor(rnd(k + 3) ** 2 * 5);
  const price = Math.round(c[2] * (0.45 + 1.1 * rnd(k + 4)) * (1 + 0.18 * Math.sin((d.getUTCMonth() - 3) * 0.5236) * c[3]) * 100) / 100;
  return [d.toISOString().slice(0, 10), 400000001 + i, cities[Math.floor(rnd(k + 5) ** 1.7 * 12)], c[0], q < 0.58 ? 'Web' : q < 0.83 ? 'Store' : 'Partner', units, price, Number((units * price).toFixed(2)), rnd(k + 6) < 0.94];
};
