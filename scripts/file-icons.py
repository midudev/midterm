# /// script
# requires-python = ">=3.12"
# dependencies = ["picosvg==0.23.0", "skia-pathops==0.9.2"]
# ///
"""uv run scripts/file-icons.py — actualiza el catálogo incluido en el binario.

Solo se ejecuta al actualizar los iconos. Convierte los SVG de Material Icon Theme
en trazados de 24×24 para src/logos.rs. El contorno de las carpetas lo pone Midterm.
https://github.com/material-extensions/vscode-material-icon-theme (MIT)
"""

import hashlib
import io
import json
import re
import tarfile
import urllib.request
from collections import defaultdict
from functools import reduce
from pathlib import Path

from picosvg.geometric_types import Rect
from picosvg.svg import SVG
from picosvg.svg_transform import Affine2D

VERSION = "5.41.0"
SHA256 = "4cea1bd14637a465c01c1dcc11ffdf2b953de73e30d5e3215c3e828e0218bf6f"
OUT = Path(__file__).resolve().parents[1] / "assets/file-icons"


def package():
    url = f"https://registry.npmjs.org/material-icon-theme/-/material-icon-theme-{VERSION}.tgz"
    data = urllib.request.urlopen(url, timeout=30).read()
    assert hashlib.sha256(data).hexdigest() == SHA256
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        return {p.name: tar.extractfile(p).read() for p in tar if p.isfile()}


def aliases(mapping, **groups):
    for icon, keys in groups.items():
        for key in keys.split():
            mapping[key] = icon.replace("_", "-")


def associations(theme):
    files, exts, dirs = (theme[k] for k in ("fileNames", "fileExtensions", "folderNames"))
    # En VS Code algunos iconos dependen del lenguaje que detecta el editor.
    # Aquí basta la ruta, incluso para los ficheros que todavía no se han abierto.
    aliases(
        files,
        rust="cargo.toml cargo.lock rust-toolchain rust-toolchain.toml clippy.toml .clippy.toml rustfmt.toml .rustfmt.toml",
        docker=".dockerignore .containerignore containerfile compose.yaml compose.yml",
        dart="pubspec.yaml pubspec.lock",
        php="composer.json composer.lock",
        gemfile="gemfile.lock",
        python_misc="pipfile.lock .python-version",
        claude="claude.md claude.local.md .claude.json",
        gemini_ai="gemini.md",
        copilot="copilot-instructions.md",
        agent="agents.local.md",
        console=".zshrc .zprofile .zshenv .zlogin .bashrc .bash_profile .profile .zsh_history .bash_history",
        git=".git-blame-ignore-revs .gitmessage .mailmap",
        github_actions_workflow=".github/workflows/*.yml",
        swift="package.resolved",
        folder_cloudflare="cloudflare.config.ts cloudflare.config.js",
        go_mod="go.work.sum",
        license="copying copying.md licence licence.md",
    )
    aliases(
        exts,
        xml="entitlements stringsdict pbxproj xcscheme xcworkspacedata",
        i18n="strings xcstrings",
        settings="xcconfig",
        ruby="gem",
        console="command zsh-theme",
        systemd="service socket timer target mount",
        salesforce="trigger",
        matlab="mlx",
    )
    aliases(
        dirs,
        console="shell shells bash zsh fish terminal",
        folder_packages="homebrew",
        folder_python=".venv venv __pycache__ .pytest_cache .ruff_cache",
        folder_config=".config .settings",
        folder_gh_workflows="workflows",
        folder_i18n="locales l10n",
        folder_swift="xcode",
        folder_gitlab=".gitlab-ci",
        folder_node=".nvm",
        folder_cloudflare=".wrangler .cloudflare",
        folder_test="__tests__ __snapshots__ e2e",
        folder_macos="mac darwin",
        folder_public="wwwroot",
        folder_lib="crates",
        folder_database="db",
        vite=".vite vite .vitepress",
        pnpm=".pnpm .pnpm-store pnpm",
        npm=".npm npm",
        bun=".bun bun",
        deno=".deno deno",
        nx=".nx nx",
        parcel=".parcel-cache",
        react="react .react react-native",
        ruby="ruby .gem",
        maven=".mvn",
        c="c",
        cpp="cpp c++",
        csharp="csharp",
        webassembly="wasm",
        elixir="elixir",
        folder_dist="obj",
        folder_ci="cd",
        folder_keys=".ssh .gnupg",
        folder_kubernetes=".kube",
        vim=".vim nvim .nvim",
        jest="jest .jest",
        vitest="vitest .vitest",
        playwright="playwright playwright-report",
        prettier=".prettier",
        folder_vscode=".vscode-test .vscode-insiders",
        folder_docker=".devcontainer",
        folder_rust=".rustup",
        folder_temp=".eslintcache .sass-cache",
    )
    # Las extensiones con punto inicial son nombres de ficheros ocultos.
    for key in list(exts):
        if key.startswith("."):
            files[key] = exts.pop(key)
    # El hexágono liso de folder-node pierde el «JS» al separar la insignia.
    for key, icon in dirs.items():
        if icon == "folder-node":
            dirs[key] = "nodejs"
    return files, exts, dirs


def rgb(value):
    if value == "black":
        return "000000"
    value = value.removeprefix("#").lower()
    if len(value) == 3:
        value = "".join(c * 2 for c in value)
    assert re.fullmatch("[0-9a-f]{6}", value), value
    return value


def contrast(color, light):
    # Elevar el contraste de los símbolos de un solo color sobre fondos claros y oscuros.
    channels = bytes.fromhex(color)
    intensity = sum(v * w for v, w in zip(channels, (0.213, 0.715, 0.072)))
    if light and intensity > 136:
        return bytes(round(v * 136 / intensity) for v in channels).hex()
    if not light and intensity < 135:
        return bytes(round(255 - (255 - v) * 120 / (255 - intensity)) for v in channels).hex()
    return color


def artwork(svg, folder, light):
    paths = svg.shapes()
    if folder:
        assert paths[0].id == "folder"
        base, *paths = paths
        # Sobre fondo transparente el tono pálido del motivo se confunde con un
        # tema claro. Usamos el tono de la carpeta, o la tinta del tema para grises.
        color = rgb(base.fill)
        channels = bytes.fromhex(color)
        neutral = max(channels) - min(channels) < 48
    box = reduce(Rect.union, (p.bounding_box() for p in paths))
    scale = 23.8 / max(box.w, box.h)
    matrix = Affine2D.identity().translate(12, 12).scale(scale).translate(-box.x - box.w / 2, -box.y - box.h / 2)
    result = []
    for path in paths:
        d = path.apply_transform(matrix).round_floats(2).d
        d = re.sub(r" (?=[A-Z])|,(?=-)", "", d)
        if folder:
            paint = "Ink" if neutral else f"Solid(0x{contrast(color, light)})"
        else:
            fill = path.fill
            # Los pocos degradados del tema se simplifican a su color central.
            if fill.startswith("url("):
                stops = svg.xpath(f'//*[@id="{fill[5:-1]}"]/*')
                fill = stops[len(stops) // 2].get("stop-color")
            color = rgb(fill)
            if len({p.fill for p in paths}) == 1:
                color = contrast(color, light)
            paint = f"Solid(0x{color})"
        result.append(f'colored("{d}", Paint::{paint}, 0.0)')
    assert result
    return "logo(&[" + ", ".join(result) + "])"


def main():
    source = package()
    theme = json.loads(source["package/dist/material-icons.json"])
    groups = defaultdict(lambda: [[], [], []])
    for i, table in enumerate(associations(theme)):
        for name, icon in {k.lower(): v for k, v in table.items()}.items():
            assert not re.search(r"\s", name)
            groups[icon][i].append(name)

    def load(icon):
        path = theme["iconDefinitions"][icon]["iconPath"].split("/")[-1]
        return SVG.fromstring(source["package/icons/" + path].decode()).topicosvg()

    lines = [
        f"// Material Icon Theme {VERSION} (MIT). Generado con scripts/file-icons.py.",
        "#[rustfmt::skip]",
        "static CATALOG: &[Entry] = &[",
    ]
    for icon, keys in sorted(groups.items()):
        folder = icon.startswith("folder-")
        svg = load(icon)
        dark = artwork(svg, folder, False)
        if not folder and icon + "_light" in theme["iconDefinitions"]:
            svg = load(icon + "_light")
        light = artwork(svg, folder, True)
        light = "None" if light == dark else f"Some({light})"
        lines.append(f"    Entry {{ // {icon}")
        for field, names in zip(("files", "extensions", "folders"), keys):
            lines.append(f'        {field}: "{" ".join(sorted(names))}",')
        lines.extend([f"        dark: {dark},", f"        light: {light},", "    },"])
    OUT.mkdir(exist_ok=True)
    (OUT / "catalog.rs").write_text("\n".join(lines + ["];", ""]))
    (OUT / "LICENSE").write_bytes(source["package/LICENSE"])
    print(len(groups), "iconos.", *(sum(len(keys[i]) for keys in groups.values()) for i in range(3)))


if __name__ == "__main__":
    main()
