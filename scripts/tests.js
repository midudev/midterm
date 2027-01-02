// bun scripts/tests.js [--verbose]
import { $ } from "bun";
import { existsSync } from "node:fs";
import { join } from "node:path";

process.chdir(import.meta.dir + "/..");
const cargo = ["cargo", "test", "--workspace", "--locked", "--no-fail-fast"];
const verbose = Bun.argv.includes("--verbose");

async function run(name, args) {
  const start = performance.now();
  const result = await $`${args} 2>&1`.quiet().nothrow();
  const elapsed = Math.round(performance.now() - start);
  const ok = result.exitCode === 0;
  console.log(`${ok ? "✓" : "✗"} ${name} · ${elapsed} ms`);
  if (!ok || verbose) process.stdout.write(result.stdout);
  if (!ok) process.exitCode = 1;
}

// On the first build a single Cargo instance can spread all dependencies across cores.
// If build artifacts already exist, overlap WebKit and unit tests on macOS.
const debug = join(Bun.env.CARGO_TARGET_DIR || "target", "debug");
const rust =
  process.platform === "darwin" && existsSync(debug)
    ? [
        run("Integración y WebKit", [...cargo, "--test", "*"]),
        run("Pruebas unitarias de Rust", [...cargo, "--lib", "--bins"]),
      ]
    : [run("Rust", cargo)];

await Promise.all([
  ...rust,
  run("Web, cliente remoto y MCP", [process.execPath, "test", "--parallel=2"]),
]);
