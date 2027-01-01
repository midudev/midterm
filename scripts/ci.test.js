// Lo que mantiene a salvo las releases y nadie nota si se rompe.
import { expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const root = join(import.meta.dir, "..");
const yaml = (path) => Bun.YAML.parse(readFileSync(join(root, path), "utf8"));
const steps = (list = []) =>
  list.flatMap((s) => [s, ...steps(s?.parallel)]).filter((s) => s?.uses);

/**
 * Las condiciones con que un paso no llega a restaurar la caché en una etiqueta. Enteras: con un
 * `||` detrás ya no lo aseguran, así que una nueva hay que mirarla y añadirla aquí.
 */
const SAFE = new Set([
  "false",
  "github.ref_type != 'tag'",
  "github.ref == 'refs/heads/main'",
  "github.ref != 'refs/heads/main' && github.ref_type != 'tag'",
  "github.event_name == 'pull_request' && !startsWith(steps.restore.outputs.cache-matched-key, steps.key.outputs.same)",
]);

// Cualquier job de main puede escribir en la caché, y las pruebas de una etiqueta corren en la misma
// ejecución que firma la release: con lo que saliera de ahí podrían cambiar sus artefactos.
test("a tag never restores a cache", () => {
  const actions = readdirSync(join(root, ".github/actions")).map(
    (a) => `.github/actions/${a}/action.yml`,
  );
  const workflows = readdirSync(join(root, ".github/workflows")).map(
    (w) => `.github/workflows/${w}`,
  );
  const all = [
    ...actions.map((path) => [path, steps(yaml(path).runs.steps)]),
    ...workflows
      .map((path) => [path, yaml(path)])
      .filter(([, w]) => w.on.push?.tags)
      .map(([path, w]) => [
        path,
        Object.values(w.jobs).flatMap((job) => steps(job.steps)),
      ]),
  ];
  const caches = all.flatMap(([path, list]) =>
    list
      .filter((s) => s.uses.startsWith("actions/cache"))
      .map((s) => [path, String(s.if)]),
  );
  expect(caches.length).toBeGreaterThan(6);
  expect(caches.filter(([, when]) => !SAFE.has(when))).toEqual([]);
});

// `grep -F` busca cada línea del nombre por separado: una copiada de las sumas firmadas bastaría.
test("a package name cannot carry a signed line", () => {
  const repo = mkdtempSync(join(tmpdir(), "midterm-repo-"));
  try {
    const pool = join(repo, "deb/pool/main");
    mkdirSync(pool, { recursive: true });
    const verify = () =>
      spawnSync("bash", [join(root, "scripts/linux-repo.sh"), "verify", repo], {
        encoding: "utf8",
      });
    expect(verify().status).toBe(0);
    writeFileSync(
      join(
        pool,
        `evil_9.9.9_amd64.deb\n${"0".repeat(64)}  midterm_1.0.0_amd64.deb\nX: a_all.deb`,
      ),
      "x",
    );
    const { status, stderr } = verify();
    expect(status).toBe(1);
    expect(stderr).toContain("Nombre no permitido");
  } finally {
    rmSync(repo, { recursive: true });
  }
});
