// Builds one platform package (pirgano-search-<os>-<cpu>) around a compiled binary.
// Usage: node make-platform-package.mjs <os> <cpu> <path/to/pirgano[.exe]> <version> <outdir>
// os/cpu use Node's names: linux|darwin|win32, x64|arm64. The release workflow calls it.
import { mkdirSync, copyFileSync, writeFileSync, chmodSync } from "node:fs";
import { join, basename } from "node:path";

const [os, cpu, binary, version, outRoot] = process.argv.slice(2);
if (!os || !cpu || !binary || !version || !outRoot) {
  console.error("usage: node make-platform-package.mjs <os> <cpu> <binary> <version> <outdir>");
  process.exit(2);
}
const name = `pirgano-search-${os}-${cpu}`;
const dir = join(outRoot, name);
mkdirSync(join(dir, "bin"), { recursive: true });
const exe = os === "win32" ? "pirgano.exe" : "pirgano";
copyFileSync(binary, join(dir, "bin", exe));
if (os !== "win32") chmodSync(join(dir, "bin", exe), 0o755);
const pkg = {
  name,
  version,
  description: `The pirgano binary for ${os}-${cpu} (installed by pirgano-search)`,
  license: "MIT",
  repository: { type: "git", url: "git+https://github.com/Adrihp06/pirgano.git" },
  os: [os],
  cpu: [cpu],
  files: [`bin/${exe}`],
  preferUnplugged: true,
};
if (os === "linux") pkg.libc = ["glibc"];
writeFileSync(join(dir, "package.json"), JSON.stringify(pkg, null, 2) + "\n");
console.log(`${dir} (${basename(binary)})`);
