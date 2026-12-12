#!/usr/bin/env node
// Runs the pirgano binary from the platform package npm installed next to this one
// (pirgano-search-<platform>-<arch>, an optional dependency). No download at install time.
"use strict";
const { spawnSync } = require("child_process");
const path = require("path");

const pkg = `pirgano-search-${process.platform}-${process.arch}`;
const exe = process.platform === "win32" ? "pirgano.exe" : "pirgano";
let bin = process.env.PIRGANO_BINARY;
if (!bin) {
  try {
    bin = path.join(path.dirname(require.resolve(`${pkg}/package.json`)), "bin", exe);
  } catch {
    console.error(
      `pirgano: no binary for ${process.platform}-${process.arch} (package ${pkg} is missing).\n` +
        "Reinstall without --no-optional, or install with pip/uv: `uvx pirgano-search`."
    );
    process.exit(1);
  }
}
const r = spawnSync(bin, process.argv.slice(2), { stdio: "inherit" });
if (r.error) {
  console.error(`pirgano: ${r.error.message}`);
  process.exit(1);
}
process.exit(r.status === null ? 1 : r.status);
