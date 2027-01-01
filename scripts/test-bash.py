#!/usr/bin/env python3
"""Prueba de extremo a extremo de assets/shell/midterm.bash: un bash de verdad en un PTY, lanzado
como lo lanza midterm (`bash --posix -l` con `ENV`, ver `bash_integration` en src/pane.rs), con
una carpeta de usuario de mentira. Comprueba las marcas OSC 133 de cada orden, que tu
PROMPT_COMMAND sigue viendo `$?`, la orden que se reanuda (`MIDTERM_RUN`) y la que no va al
historial (CSI 7717 ~).

Necesita bash 4.4 o posterior: en Linux, `scripts/linux.sh run python3 scripts/test-bash.py`.
"""

import errno
import os
import pty
import re
import select
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPT = os.path.join(ROOT, "assets", "shell", "midterm.bash")


def run(argv, lines, env, *, resume=True):
    pid, fd = pty.fork()
    if pid == 0:
        os.execvpe(argv[0], argv, env)
    out = bytearray()
    cursor = 0

    def read_until(mark=None):
        nonlocal cursor
        end = time.monotonic() + 5
        while True:
            if mark:
                pos = out.find(mark, cursor)
                if pos >= 0:
                    cursor = pos + len(mark)
                    return
            remaining = end - time.monotonic()
            if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
                raise TimeoutError(f"bash no envió {mark or 'EOF'}: {out[-500:]!r}")
            try:
                chunk = os.read(fd, 65536)
            except OSError as exc:
                if exc.errno != errno.EIO:  # Linux indica el cierre del PTY con EIO.
                    raise
                chunk = b""
            if not chunk:
                if mark:
                    raise EOFError(f"bash terminó antes de enviar {mark!r}: {out[-500:]!r}")
                return
            out.extend(chunk)

    try:
        # MIDTERM_RUN dibuja su propio prompt. Para cada orden esperamos el
        # siguiente A y B, sin contar como prompt un redibujado de readline (B).
        if resume:
            read_until(b"\x1b]133;D;")
        for line in [*lines, "exit"]:
            read_until(b"\x1b]133;A\x07")
            read_until(b"\x1b]133;B\x07")
            os.write(fd, line.encode() + b"\r")
        read_until()
    finally:
        os.close(fd)
        os.waitpid(pid, 0)
    return out.decode(errors="replace")


def main():
    version = subprocess.run(["bash", "-c", "echo ${BASH_VERSINFO[0]} ${BASH_VERSINFO[1]}"], capture_output=True, text=True)
    major, minor = map(int, version.stdout.split())
    if (major, minor) < (4, 4):
        print(f"bash {major}.{minor}: hace falta 4.4 o posterior")
        return 1

    with tempfile.TemporaryDirectory() as home:
        return check_shell(major, minor, home)


def check_shell(major, minor, home):
    with open(f"{home}/.bash_profile", "w") as f:
        f.write("export FROM_PROFILE=1\n. ~/.bashrc\n")
    with open(f"{home}/.bashrc", "w") as f:
        # Como starship: rehace PS1 en cada prompt y enseña el código de salida.
        f.write("HISTCONTROL=ignorespace\nHISTFILE=~/.hist\nPROMPT_COMMAND='_u=$?; PS1=\"[u$_u]\\$ \"'\n")
        # Ninguna prueba debe ejecutar el agente real del usuario.
        f.write('claude() { echo "resumed claude $*"; }\ncodex() { echo "resumed codex $*"; }\n')
    open(f"{home}/.sudo_as_admin_successful", "w").close()
    env = {
        "PATH": os.environ["PATH"],
        "TERM": "xterm-256color",
        "HOME": home,
        "ENV": SCRIPT,
        "MIDTERM_BASH_INJECT": "1",
        "HISTFILE": f"{home}/.bash_history",
        "MIDTERM_BASH_UNEXPORT_HISTFILE": "1",
        "MIDTERM_RUN": "claude --resume test-123",
        "MIDTERM_KEY": "c0ffee",
    }
    out = run(
        ["bash", "--posix", "-l"],
        [
            "echo profile=$FROM_PROFILE",
            "false",
            "",
            " echo secret",
            "(exit 3)",
            "\x1b[7717~echo hidden",
            'echo "hist=$(history | cut -c8- | tr "\\n" "|")"',
            'echo "state=$HISTFILE $(export -p | grep -c HISTFILE) $(shopt -o posix | tr -s " \\t" " ") $(shopt login_shell | tr -s " \\t" " ")"',
            'echo "key=$(env | grep -c MIDTERM_KEY)"',
            # ^V mete el salto de línea y el tabulador en la orden, como un pegado.
            'echo "a\x16\nb\x16\t100%"',
        ],
        env,
    )
    marks = re.findall(r"\x1b\]133;([^\x07]*)\x07", out)
    # Al redibujar la línea (la tecla privada), readline vuelve a pintar el prompt: otra B igual.
    dedup = [m for i, m in enumerate(marks) if not (m == "B" and i > 0 and marks[i - 1] == "B")]
    text = re.sub(r"\x1b\][^\x07]*\x07|\x1b\[[0-9;?]*[A-Za-z]", "", out).replace("\r", "")

    expected = [
        "A", "B", "C;k=c0ffee;cmdline_url=claude --resume test-123", "D;0",
        "A", "B", "C;k=c0ffee;cmdline_url=echo profile=$FROM_PROFILE", "D;0",
        "A", "B", "C;k=c0ffee;cmdline_url=false", "D;1",
        "A", "B",  # línea vacía: ni C ni D
        "A", "B", "C;k=c0ffee;cmdline_url=", "D;0",  # con espacio delante: fuera del historial, sin texto
        "A", "B", "C;k=c0ffee;cmdline_url=(exit 3)", "D;3",
        "A", "B", "C;k=c0ffee;cmdline_url= echo hidden", "D;0",  # la de midterm: con espacio, para que no salga en ↑
    ]
    failures = []
    if dedup[: len(expected)] != expected:
        failures.append(f"marcas:\n  esperadas {expected}\n  recibidas {dedup[:len(expected)]}")
    checks = {
        "se reanuda Claude": "resumed claude --resume test-123\n" in text,
        "carga ~/.bash_profile": "profile=1" in text,
        "tu PROMPT_COMMAND ve $?": "[u1]$" in text and "[u3]$" in text,
        "historial sin la oculta ni la del espacio": re.search(r"hist=claude --resume test-123\|echo profile=\$FROM_PROFILE\|false\|\(exit 3\)\|echo", text) is not None
        and "hidden|" not in text and "secret|" not in text,
        "HISTFILE tuyo y sin exportar, sin modo POSIX, de login": "state=" + home + "/.hist 0 posix off login_shell on" in text,
        "/etc/bash.bashrc una sola vez": text.count("To run a command as administrator") <= 1,
        "la clave de las marcas no llega a lo que se ejecuta": "key=0" in text,
        "la orden conserva los saltos de línea": r'C;k=c0ffee;cmdline_url=echo "a%0Ab%09100%25"' in dedup,
    }
    codex = run(["bash", "--posix", "-l"], [], {**env, "MIDTERM_RUN": " codex resume test_2"})
    checks["se reanuda Codex"] = "resumed codex resume test_2" in codex
    rejected = run(["bash", "--posix", "-l"], [], {**env, "MIDTERM_RUN": "echo unexpected"}, resume=False)
    checks["se ignoran otras órdenes"] = "unexpected" not in rejected and "133;D;" not in rejected
    failures += [name for name, ok in checks.items() if not ok]
    if failures:
        print("FALLA:\n" + "\n".join(failures))
        print("--- salida ---\n" + text)
        return 1
    print(f"ok (bash {major}.{minor}): {len(checks) + 1} comprobaciones")
    return 0


if __name__ == "__main__":
    sys.exit(main())
