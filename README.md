[Español](README.es.md)

# midterm

A native terminal for working with coding agents. No Electron, no account, no telemetry.

![Midterm with the agents sidebar, Claude Code and a dev server in two panes, and the app they are building in the built-in browser](assets/hero.png)

- See which agents are working and which are waiting for you. `⌘J` takes you there.
- Agents can read your other panes and, on macOS, test their work in the built-in browser.
- Review and edit git changes next to the terminal with `⌘E`.
- Control your sessions from your phone, with end-to-end encryption.

## Install

- **macOS 15 (Sequoia) or later, Apple Silicon:** [download the app](https://github.com/midudev/midterm/releases/latest).
- **Windows 10 (1809) or later:** [download the installer or the portable `.exe`](https://github.com/midudev/midterm/releases/latest).
- **Linux and WSL2:** [use apt, dnf, zypper or pacman](docs/manual.en.md#install-on-linux-and-wsl2), or [download the AppImage](https://github.com/midudev/midterm/releases/latest).

To build it yourself, clone the repository and run `./scripts/install.sh` on macOS or `./scripts/install-linux.sh` on [Linux](docs/manual.en.md#building-from-source). You need Rust 1.90 or later.

Once it is open, `⌘P` finds any action. On Linux and Windows, use `Ctrl+Shift` instead of `⌘`.

## What runs by default

Midterm checks for new versions, updates your installed agents, asks their providers how much usage you have left, and lets agents read your panes and use the built-in browser with your logins. You can turn each one off in Preferences. [Security](SECURITY.md) explains what it can access.

## More

[Manual](docs/manual.en.md) · [Contributing](CONTRIBUTING.md) · [GPL-3.0](LICENSE)
