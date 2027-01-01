<p align="right">
  <strong>English</strong> · <a href="README.es.md">Español</a>
</p>

<p align="center">
  <img src="assets/hero.png" alt="midterm workspace showing the Agents sidebar on the left, a Claude Code card verifying a change with midterm MCP tools, a terminal card with command blocks and git chips, and a live local preview in the built-in WebKit browser" />
</p>

<h1 align="center">midterm</h1>

<p align="center">
  <strong>The native terminal built for coding with AI agents.</strong><br />
  Fast, lightweight, and local-first — 0% idle CPU, ~3 MB own memory, zero Electron, zero accounts, zero telemetry.
</p>

<p align="center">
  <a href="#why-midterm">Features</a> ·
  <a href="#install">Install</a> ·
  <a href="#essential-shortcuts">Shortcuts</a> ·
  <a href="#configuration">Configuration</a> ·
  <a href="#documentation">Docs</a>
</p>

---

**midterm** is a native terminal emulator written in Rust on top of the Alacritty core — rendered with Metal on macOS, Vulkan on Linux and WSL2, and Direct3D 12 on Windows. It keeps your AI coding agents, terminal blocks, git diffs, local dev servers, and live browser preview together in one calm, keyboard-first workspace.

## Why midterm

### Built for AI coding agents

- **Start from what you want to build.** Launch into a prompt box where you can type (or dictate by voice on macOS, using Apple's speech recognition), attach files, pick a recent folder, agent, and model, and get moving — or open a regular shell.
- **Every agent in one sidebar.** Track running agents across all windows and spaces grouped by project folder, with instant search (`⇧⌘F`), filters (*All*, *Waiting*, *Working*), signed-in account quota rings, and archived conversations. Recognizes **20 agents** out of the box with official SVG logos and process detection: Claude Code, Codex, Antigravity, Gemini CLI, GitHub Copilot CLI, opencode, Amp, Grok Build, Qwen Code, Kiro, Mistral Vibe, Goose, Cline, Kimi, Junie, Kilo Code, MiniMax CLI, Pi, Hermes Agent, and OpenClaw.
- **Know the second an agent needs you.** Real-time status indicators (including full Claude Code `OSC 7501` support: working, subagents, permission prompts, and turn duration), in-window notices, native OS notifications, and Dock bounce. Press `⌘J` from anywhere to jump straight to the agent waiting on you.
- **Agents see what you see (built-in MCP).** Agents running inside midterm can read other panes (`list_panes`, `read_pane`) and drive the built-in browser (`browser_navigate`, `browser_snapshot`, `browser_click`, `browser_fill`, `browser_screenshot`, `browser_console`, `browser_network`, `browser_eval`, and more) to inspect their own changes. By default, Midterm registers its MCP server with Claude Code, Codex, Grok Build, Antigravity, Copilot CLI, opencode, and Pi. The browser keeps your logins between sessions, so an agent misled by a page could act on sites where you are signed in. Turn off **Agent tools (MCP)** in Preferences to block access. Browser tools require macOS.
- **Local usage analytics.** Midterm reads local logs to show token usage, activity heatmaps, models, projects, and API-equivalent cost (`⇧⌘U`). Those logs stay on your computer.
- **Account quotas and updates.** To show remaining usage in the sidebar, Midterm can query configured agents and their providers. Installed agents also run their own update commands in the background. Both features are on by default. You can turn off **Agent quotas** and **Keep agents updated** independently in Preferences.

### Workspace, browser & code tools

- **Spaces & auto-tiling cards.** Tabs are spaces of rounded, auto-tiling cards. Drag headers to rearrange, resize or collapse panes into vertical strips, maximize (`⇧⌘↩`), pop any pane into a floating card (`⌥⌘F`), and undo accidental closes (`⌘Z`).
- **Built-in WebKit browser & PiP (macOS).** Start a dev server (`npm run dev`, `vite`, `cargo run`…) and open it right beside your terminal in a native `WKWebView` (0 MB added to the `.app`, vs ~250 MB for Chromium). Pick DOM elements directly into your agent prompt, and watch `agent-browser` sessions in a floating Picture-in-Picture viewer.
- **Git diff & inline file Quick Peek.** Press `⌘E` (or click the branch/diff prompt chip) to open a virtualized, syntax-highlighted git diff panel with word-level highlights and inline editing. Hover any file path in terminal output for a Quick Peek card (highlighted code, Quick Look thumbnails for images/PDFs, or directory listings); click to edit inline or `cd` into folders.
- **Project files.** Press `⇧⌘E` to browse the active pane's project in the sidebar: a tree that follows the folder of the terminal you're in, with each file's tech logo and its git status (what your agent just touched shows up as it happens). Click to open a file in the built-in editor, drag it into a terminal or agent prompt to paste its path, or search the whole project by name.
- **Smart panels.** Dedicated side panels for **Agents** (`⇧⌘A`), **Ports** (`⇧⌘L` — auto-detects Vite, Next.js, Astro, and lets you open or stop servers), and **Processes** (`⇧⌘M` — live CPU/RAM monitor linked to the pane that spawned each process).

### A fast, modern terminal

- **Command blocks & custom prompt.** Every command and its output form a selectable block with duration and exit status (`⌘↑` / `⌘↓`, `⌘C` copies the full output). The built-in chip prompt shows your folder, project tech icon, git branch, and diff stats with no Nerd Font required (or set `prompt = "shell"` to keep Starship, Powerlevel10k, etc.).
- **Editor-style input.** Click anywhere in the command line to move the cursor, accept fish-style inline autosuggestions (`⇥` / `→`), browse your zsh history interactively (`↑`), or open the fuzzy command palette (`⌘P`).
- **Pick up where you left off.** Windows, spaces, card layouts, scrollback, and Claude Code conversations (`claude --resume`) restore automatically when you reopen midterm.

### Remote control & Stream mode

- **Control from your phone.** Scan a QR code to monitor and control agents and terminals from your phone over 4G or any network — approve or reject prompts in one tap, read live output, queue messages, and get Web Push alerts when away from your desk. Messages are end-to-end encrypted (`AES-256-GCM`) between your computer and your phone. By default they travel through a Cloudflare Worker run by the Midterm maintainer, which sees connection metadata but not their contents. It also serves the phone web app, so use it only if you trust it, or [host your own](remote/README.md). Off until you turn it on.
- **Stream mode.** Made for demos, recordings, and livestreams: redacts API keys, JWTs, `.env` dumps, and private keys across terminal output, diffs, and previews; enlarges font size; and displays an on-screen keystroke overlay while suppressing password prompts.

### Native engineering

- **Rust + Metal / Vulkan / Direct3D 12 + Alacritty core.** No Electron, no account, no telemetry. **0% idle CPU**, **~3 MB** own heap memory, **~3.8 MB** ZIP download on macOS.

## Platform support

| Capability | macOS (27+) | Linux (Wayland / X11) & WSL2 | Windows |
| --- | :---: | :---: | :---: |
| Terminal | Yes | Yes | ConPTY |
| Command blocks | zsh and bash | zsh and bash | PowerShell and Git Bash |
| Spaces, floating cards, Agents sidebar, usage stats, Smart panels | Yes | Yes | Yes |
| Git diff panel, Quick Peek, Stream mode, Remote control | Yes | Yes | Yes |
| MCP pane tools (`list_panes`, `read_pane`) | Yes | Yes | Yes |
| Renderer | Metal or CPU | Vulkan (`wgpu`) or CPU | Direct3D 12 or CPU |
| Browser | WebKit and MCP `browser_*` | System browser | System browser |
| Voice dictation and background blur | Yes | — | — |

The custom prompt and history suggestions require zsh. See the [Linux and WSL](docs/linux.md) and [Windows](docs/windows.md) guides for platform details.

## Install

### macOS

Requires **macOS 27+** on **Apple Silicon (`arm64`)**. Download `Midterm-<version>-macos-arm64.zip` from [GitHub Releases](https://github.com/midudev/midterm/releases/latest) (signed with Developer ID and notarized by Apple), unzip it, and move **Midterm.app** to `/Applications`. You can verify the download with its `.sha256` file (`shasum -a 256 -c Midterm-*-macos-arm64.zip.sha256`).

<details>
<summary><strong>Build from source (macOS)</strong></summary>

Requires [Rust](https://rustup.rs) (1.90+) and the Xcode Command Line Tools (`xcode-select --install`):

```sh
git clone https://github.com/midudev/midterm && cd midterm
./scripts/install.sh
```

Installs to `/Applications/Midterm.app`. To update later, run `git pull && ./scripts/install.sh`.

</details>

### Windows

Requires **Windows 10 (1809 or later) or Windows 11**. Download the `.msi` installer or portable `.exe` from [GitHub Releases](https://github.com/midudev/midterm/releases/latest). Choose **x64** for Intel or AMD and **ARM64** for Windows on ARM. The [SHA-256 checksums have an OpenPGP signature](docs/manual.en.md#windows). The binaries do not carry an Authenticode signature.

Press `Ctrl+Shift+P` to open PowerShell, CMD, Git Bash or WSL. To change the default shell, set `shell = "git-bash"` or another [profile](docs/manual.en.md#windows) in `%APPDATA%\midterm\config.toml`. WSL is optional.

### Linux & WSL2

Works on **X11**, **Wayland**, and **WSL2** (via WSLg) on `x86_64` and `arm64` (glibc 2.35+: Ubuntu 22.04+, Debian 12+, Fedora 36+, openSUSE Tumbleweed, Arch).

Signed repositories are hosted at `pkg.midudev.com` so updates arrive through your system package manager. Before you trust the signing key, check that its fingerprint is `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F`:

<details>
<summary><strong>Debian, Ubuntu & WSL (apt)</strong></summary>

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://pkg.midudev.com/midterm/midterm.gpg | sudo tee /etc/apt/keyrings/midterm.gpg >/dev/null
gpg --show-keys --fingerprint /etc/apt/keyrings/midterm.gpg   # compare it with the one above
echo "deb [signed-by=/etc/apt/keyrings/midterm.gpg] https://pkg.midudev.com/midterm/deb stable main" |
  sudo tee /etc/apt/sources.list.d/midterm.list
sudo apt update && sudo apt install midterm
```

</details>

<details>
<summary><strong>Fedora & RHEL 10 (dnf)</strong></summary>

```sh
sudo curl -fsSL -o /etc/yum.repos.d/midterm.repo https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo dnf install midterm   # compare the fingerprint before accepting the key
```

</details>

<details>
<summary><strong>openSUSE (zypper)</strong></summary>

```sh
sudo zypper addrepo -f https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo zypper install midterm   # compare the fingerprint before accepting the key
```

</details>

<details>
<summary><strong>Arch Linux (pacman)</strong></summary>

```sh
curl -fsSL https://pkg.midudev.com/midterm/midterm.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key D2757C92046F49C9C3C24C8A718F01D0243D776F
printf '\n[midterm]\nServer = https://pkg.midudev.com/midterm/arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu midterm
```

</details>

<details>
<summary><strong>Build from source (Linux / WSL)</strong></summary>

Requires Rust 1.90+ and the development headers for `fontconfig`, `FreeType`, and `OpenSSL`:

```sh
sudo apt install build-essential pkg-config libfontconfig-dev libfreetype-dev libssl-dev
git clone https://github.com/midudev/midterm && cd midterm
./scripts/install-linux.sh
```

Installs to `~/.local`.

</details>

Standalone `.deb`, `.rpm`, `.pkg.tar.zst`, `AppImage`, and `.tar.gz` archives (with signed `SHA256SUMS.asc`) are also available on [GitHub Releases](https://github.com/midudev/midterm/releases).

## Essential shortcuts

> On Windows, Linux and WSL, `Ctrl+Shift` replaces `⌘`, `Ctrl+Shift+Alt` replaces `⇧⌘`, and `Ctrl+Alt` replaces `⌥⌘` / `⌃⌘`.

| Shortcut | Action |
| --- | --- |
| `⌘T` / `⌘D` | New space / new terminal card in current space |
| `⌥⌘D` / `⇧⌘D` | Split right / split down |
| `⇧⌘↩` / `⌥⌘F` | Maximize card / float card |
| `⌘Z` *(over tab bar)* | Reopen last closed card or space |
| `⌘J` | Jump to the agent that needs you |
| `⇧⌘F` | Search agents in sidebar |
| `⌘P` | Command palette & fuzzy history |
| `⌘E` | Git diff panel |
| `⇧⌘E` | Project files in sidebar |
| `⇧⌘A` / `⇧⌘L` / `⇧⌘M` | Agents / Ports / Processes smart panels |
| `⇧⌘U` | Agent usage analytics |
| `⌘↑` / `⌘↓` | Previous / next command block (`⌘C` copies output) |
| `↑` *(at prompt)* | Interactive history menu |
| `⌘,` / `⌘⌥,` | Preferences / edit `config.toml` |

## Configuration

Open Preferences with `⌘,` on macOS or `Ctrl+Shift+,` on Linux and Windows. The settings file is `~/.config/midterm/config.toml` on macOS and Linux and `%APPDATA%\midterm\config.toml` on Windows.

```toml
language = "en"              # "en" | "es"
theme = "dark"               # system, dark, light, dracula, nord, one-dark,
                             # tokyo-night, catppuccin-mocha/latte, gruvbox-dark/light
font_size = 13.0
prompt = "midterm"           # "midterm" (chips) | "shell" (keep your own prompt)
check_updates = true         # check GitHub for new Midterm releases
update_agents = true         # let installed agents run their own update commands
agent_quotas = true          # check remaining usage with agent providers
agent_tools = true           # register MCP and allow access to other panes
restore_session = true       # save sessions and terminal output on this computer
stream_mode = false          # mask recognized secrets, enlarge text, show keystrokes
```

See the [manual](docs/manual.en.md#configuration) for all settings. Midterm checks for new versions on startup and every six hours. Installation requires a click. On macOS, the updater checks the Developer ID signature and Gatekeeper assessment. On Windows and Linux, it checks the signed manifest with `gpgv` and verifies the package checksum. Without a verifier it opens the release page. Use your system package manager for packaged Linux installations.

## Documentation

- [Security](SECURITY.md) — private reports, permissions and download verification
- [Manual](docs/manual.en.md) — shortcuts, shell integration and `config.toml` reference
- [Windows](docs/manual.en.md#windows) — shell profiles, installer, portable executable and verification
- [Linux & WSL](docs/linux.md) — signed repos, standalone packages, Linux shortcuts, platform differences, and WSL2 testing *(in Spanish)*
- [Development](docs/desarrollo.md) — building, testing, live watch script, and internal architecture *(in Spanish)*
- [Remote Control Relay](remote/README.md) — end-to-end encryption protocol and self-hosting the Cloudflare Worker *(in Spanish)*
- [Benchmarks](scripts/bench/README.md) — memory footprint, throughput, and CPU benchmark suite *(in Spanish)*

## Contributing

Bug reports, ideas and pull requests are welcome, in English or Spanish. Start with the [contributing guide](CONTRIBUTING.md).

## License

Run `midterm --licenses` to read the application, bundled asset and [dependency notices](assets/THIRD-PARTY-NOTICES.txt) offline. This also works with the standalone Windows executable. The fallback Wayland title font is [Cantarell](assets/fonts/LICENSE-Cantarell.txt).

[GPL-3.0](LICENSE) — you may use, study, modify, and redistribute midterm; redistributed modified versions must include their source code under the same license. The [Material Icon Theme catalog](assets/file-icons/LICENSE) is distributed under the MIT license. The bundled Hack font is licensed under [`assets/fonts/LICENSE-Hack.md`](assets/fonts/LICENSE-Hack.md), and third-party evaluation data under `model/data/external` follows the terms in [`model/data/README.md`](model/data/README.md).
