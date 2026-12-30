// Wait until npm serves a version of some packages, to whoever installs it (docs/RELEASING.md):
//
//   node tools/release/npm_wait.mjs VERSION NAME...
//
// npm accepts a publish before every reader sees it. The launcher names the platform packages
// as optional dependencies, and npm skips an optional dependency it cannot find without a word:
// whoever installs too early gets a launcher without its binary. So the release publishes the
// launcher only after this. Fails when a package is still missing after NPM_WAIT_SECONDS
// (default 900); NPM_REGISTRY is another registry, for a test.

const [version, ...names] = process.argv.slice(2);
if (!version || names.length === 0) {
  console.error("usage: node tools/release/npm_wait.mjs VERSION NAME...");
  process.exit(2);
}
const registry = (process.env.NPM_REGISTRY ?? "https://registry.npmjs.org").replace(/\/+$/, "");
const until = Date.now() + Number(process.env.NPM_WAIT_SECONDS ?? 900) * 1000;
const pause = Number(process.env.NPM_WAIT_EVERY_SECONDS ?? 10) * 1000;

/** What is missing, or null when `npm install` finds the package: its listing and its file. */
async function missing(name) {
  try {
    const signal = () => AbortSignal.timeout(20_000);
    // The listing `npm install` reads. In a scoped name (@scope/name) npm writes the slash as %2f.
    const listing = await fetch(`${registry}/${name.replace("/", "%2f")}`, { headers: { accept: "application/vnd.npm.install-v1+json" }, signal: signal() });
    if (!listing.ok) return `the listing answers ${listing.status}`;
    const tarball = (await listing.json()).versions?.[version]?.dist?.tarball;
    if (!tarball) return "the version is not listed yet";
    const file = await fetch(tarball, { method: "HEAD", signal: signal() });
    return file.ok ? null : `the file answers ${file.status}`;
  } catch (e) {
    return String(e?.cause?.message ?? e?.message ?? e);
  }
}

let left = names;
for (;;) {
  const found = await Promise.all(left.map(async (name) => [name, await missing(name)]));
  for (const [name, why] of found) console.log(why ? `${name}@${version}: ${why}` : `${name}@${version} can be installed`);
  left = found.filter(([, why]) => why).map(([name]) => name);
  if (left.length === 0) break;
  if (Date.now() + pause > until) {
    console.error(`npm does not serve ${left.map((n) => `${n}@${version}`).join(", ")} yet. The launcher was not published. Re-run this job later.`);
    process.exit(1);
  }
  await new Promise((r) => setTimeout(r, pause));
}
