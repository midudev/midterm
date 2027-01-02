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

// Cualquier job de main puede escribir en la caché de Actions: con lo que saliera de ahí podrían cambiar
// los paquetes que se firman. Una acción nueva hay que mirarla y añadirla aquí.
const SAFE = new Set([
  "actions/checkout",
  "actions/upload-artifact",
  "actions/download-artifact",
  "./.github/actions/release-build",
]);

test("what is signed never comes from a cache", () => {
  const used = [
    ...["packages", "release", "linux-repo"].flatMap((name) =>
      Object.values(yaml(`.github/workflows/${name}.yml`).jobs).flatMap((job) =>
        steps(job.steps),
      ),
    ),
    ...steps(yaml(".github/actions/release-build/action.yml").runs.steps),
  ].map((step) => step.uses.split("@")[0]);
  expect(used.length).toBeGreaterThan(10);
  expect(used.filter((action) => !SAFE.has(action))).toEqual([]);
});

// Lo que entra en una release sale de main y de una rama que sube el mantenedor, y se firma en una
// etiqueta que solo él puede crear. Un pull request no puede lanzar ninguno de los dos.
test("only main and a release branch build, and only a tag signs", () => {
  const packages = yaml(".github/workflows/packages.yml");
  const release = yaml(".github/workflows/release.yml");
  expect(packages.on).toEqual({
    push: { branches: ["main", "release/v*"] },
    workflow_dispatch: null,
  });
  expect(release.on).toEqual({ push: { tags: ["v*"] } });
  const secrets = readdirSync(join(root, ".github/workflows")).filter((name) =>
    readFileSync(join(root, ".github/workflows", name), "utf8").includes(
      "secrets.",
    ),
  );
  expect(secrets.sort()).toEqual(["linux-repo.yml", "release.yml"]);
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
