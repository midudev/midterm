// bun scripts/tests.js [--verbose]
import { $ } from "bun";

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

// En macOS WebKit necesita el hilo principal de su propio proceso. Mientras arranca,
// Cargo puede ejecutar las pruebas unitarias. En Linux y Windows basta una sola pasada.
const rust =
  process.platform === "darwin"
    ? [
        run("Integración y WebKit", [...cargo, "--test", "*"]),
        run("Pruebas unitarias de Rust", [...cargo, "--lib", "--bins"]),
      ]
    : [run("Rust", cargo)];

await Promise.all([
  ...rust,
  run("Web, cliente remoto y MCP", [process.execPath, "test"]),
]);
