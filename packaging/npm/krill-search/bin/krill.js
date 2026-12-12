#!/usr/bin/env node
// Runs the krill binary from the platform package npm installed next to this one
// (krill-search-<platform>-<arch>, an optional dependency). No download at install time.
"use strict";
const { spawnSync } = require("child_process");
const path = require("path");

const pkg = `krill-search-${process.platform}-${process.arch}`;
const exe = process.platform === "win32" ? "krill.exe" : "krill";
let bin = process.env.KRILL_BINARY;
if (!bin) {
  try {
    bin = path.join(path.dirname(require.resolve(`${pkg}/package.json`)), "bin", exe);
  } catch {
    console.error(
      `krill: no binary for ${process.platform}-${process.arch} (package ${pkg} is missing).\n` +
        "Reinstall without --no-optional, or install with pip/uv: `uvx krill-search`."
    );
    process.exit(1);
  }
}
const r = spawnSync(bin, process.argv.slice(2), { stdio: "inherit" });
if (r.error) {
  console.error(`krill: ${r.error.message}`);
  process.exit(1);
}
process.exit(r.status === null ? 1 : r.status);
