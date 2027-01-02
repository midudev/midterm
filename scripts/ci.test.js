// Safeguards that keep releases safe and go unnoticed if broken.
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

// Any job on main can write to the Actions cache: anything pulled from it could alter
// signed packages. Any new action must be reviewed and added here.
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

// What goes into a release comes from main and a maintainer-pushed branch, and is signed on a
// tag only the maintainer can create. A pull request cannot trigger either workflow.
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

// `grep -F` matches each line of the name separately: one copied from the signed checksums would suffice.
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
