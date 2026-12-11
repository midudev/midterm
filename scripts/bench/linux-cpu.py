#!/usr/bin/env python3
"""Compara dos builds con --features bench bajo el mismo compositor Wayland."""
import os
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def running(command, env, ready):
    with subprocess.Popen(command, env=env) as process:
        try:
            for _ in range(250):
                if process.poll() is not None:
                    raise RuntimeError(f"Se cerró {command[0]} durante el arranque")
                if ready.exists():
                    break
                time.sleep(0.04)
            else:
                raise TimeoutError(ready)
            yield process
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()


def measure(pid):
    proc = Path("/proc") / str(pid)

    def ticks():
        # Después del nombre entre paréntesis, utime y stime son los campos 12 y 13.
        fields = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])

    time.sleep(1)
    start, before = time.monotonic(), ticks()
    time.sleep(5)
    elapsed = time.monotonic() - start
    cpu = 1000 * (ticks() - before) / os.sysconf("SC_CLK_TCK") / elapsed
    rss = next(line for line in (proc / "smaps_rollup").read_text().splitlines() if line.startswith("Rss:"))
    return cpu, int(rss.split()[1]) / 1024


def compare(tmp, binaries):
    env = dict(os.environ, XDG_RUNTIME_DIR=str(tmp), WAYLAND_DISPLAY="wayland-test",
               MIDTERM_BENCH_SIZE="1440x900", BENCH_MODE="dense")
    for key in ("DISPLAY", "WAYLAND_SOCKET", "MIDTERM_RENDER", "MIDTERM_SCREENSHOT_NOW"):
        env.pop(key, None)
    shell = Path(__file__).resolve().with_name("shell.sh")
    weston = ["weston", "--backend=headless", "--renderer=pixman", "--width=1800", "--height=1150",
              "--socket=wayland-test", "--idle-time=0", f"--log={tmp}/weston.log"]
    samples = [[], []]
    with running(weston, env, tmp / "wayland-test"):
        for i, index in enumerate([0, 1, 1, 0] * 2):
            home = tmp / str(i)
            config = home / ".config/midterm/config.toml"
            config.parent.mkdir(parents=True)
            config.write_text(f'shell = "{shell}"\nshell_integration = false\n'
                              'agent_tools = false\nrestore_session = false\n')
            env.update(HOME=str(home), BENCH_OUT=str(home))
            with running([binaries[index]], env, home / "ready") as app:
                cpu, rss = measure(app.pid)
                samples[index].append((cpu, rss))
                print(f"{binaries[index]}  {cpu:.1f} ms/s  {rss:.2f} MiB RSS", flush=True)
    for binary, results in zip(binaries, samples):
        cpu, rss = map(statistics.median, zip(*results))
        print(f"Medianas de {binary}  {cpu:.1f} ms/s  {rss:.2f} MiB RSS")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("Uso: linux-cpu.py BIN_ANTES BIN_DESPUÉS")
    with tempfile.TemporaryDirectory() as directory:
        compare(Path(directory), [Path(arg).resolve(strict=True) for arg in sys.argv[1:]])
