#!/usr/bin/env node
// Runs the Alephgrid binary for this platform, installed by npm as an optional dependency
// (alephgrid-<platform>-<arch>, for Windows @alephgridhq/win32-<arch>; tools/release/npm.mjs
// writes them). Arguments, input/output and the exit code pass through.
"use strict";
const { spawn } = require("node:child_process");

const windows = process.platform === "win32";
const pkg = `${windows ? "@alephgridhq/" : "alephgrid-"}${process.platform}-${process.arch}`;
let bin;
try {
  bin = require.resolve(`${pkg}/bin/alephgrid${windows ? ".exe" : ""}`);
} catch {
  console.error(`alephgrid: No Alephgrid build for ${process.platform}-${process.arch}, or the optional dependency ${pkg} was not installed (npm install --include=optional).`);
  process.exit(1);
}

const child = spawn(bin, process.argv.slice(2), { stdio: "inherit" });
// Windows tells every program in the console about Ctrl-C itself, and kill() there ends the
// child at once: only wait, so that the server can stop cleanly.
if (windows) for (const sig of ["SIGINT", "SIGBREAK", "SIGHUP"]) process.on(sig, () => {});
else for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(sig, () => child.kill(sig));
child.on("exit", (code, signal) => {
  if (signal) process.kill(process.pid, signal);
  else process.exit(code ?? 1);
});
child.on("error", (e) => {
  console.error(`alephgrid: could not start ${bin}: ${e.message}`);
  process.exit(1);
});
