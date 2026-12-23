// Renders scripts/og.html to public/opengraph.png. Uses the Playwright that web/ already installs.
// Run from site/: node scripts/make-og.mjs
import { createRequire } from 'node:module';

const { chromium } = createRequire(new URL('../../web/package.json', import.meta.url))('@playwright/test');
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1200, height: 630 } });
await page.goto(new URL('./og.html', import.meta.url).href);
await page.evaluate(() => document.fonts.ready);
await page.screenshot({ path: new URL('../public/opengraph.png', import.meta.url).pathname });
await browser.close();
console.log('wrote opengraph.png');
