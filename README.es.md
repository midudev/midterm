[English](README.md)

# midterm

Una terminal nativa para trabajar con agentes de programación. Sin Electron, sin cuenta y sin telemetría.

![Midterm con la barra de agentes, Claude Code y un servidor de desarrollo en dos paneles, y la aplicación que están haciendo en el navegador integrado](assets/hero.png)

- Mira qué agentes trabajan y cuáles te esperan. `⌘J` te lleva hasta ellos.
- Los agentes pueden leer tus otros paneles y, en macOS, probar su trabajo en el navegador integrado.
- Revisa y edita los cambios de git junto a la terminal con `⌘E`.
- Controla tus sesiones desde el móvil, con cifrado de punta a punta.

## Instalar

- **macOS 15 (Sequoia) o posterior, Apple Silicon:** [descarga la aplicación](https://github.com/midudev/midterm/releases/latest).
- **Windows 10 (1809) o posterior:** [descarga el instalador o el `.exe` portátil](https://github.com/midudev/midterm/releases/latest).
- **Linux y WSL2:** [usa apt, dnf, zypper o pacman](docs/linux.md#con-el-gestor-de-paquetes), o [descarga el AppImage](https://github.com/midudev/midterm/releases/latest).

Para compilarla, clona el repositorio y ejecuta `./scripts/install.sh` en macOS o `./scripts/install-linux.sh` en [Linux](docs/linux.md#desde-el-código). Necesitas Rust 1.90 o posterior.

Con la terminal abierta, `⌘P` encuentra cualquier acción. En Linux y Windows, usa `Ctrl+Mayús` en lugar de `⌘`.

## Lo que viene activado

Midterm busca versiones nuevas, actualiza los agentes que tengas instalados, pregunta a sus proveedores cuánto uso te queda y deja que los agentes lean tus paneles y usen el navegador integrado con tus sesiones iniciadas. Puedes apagar cada cosa en Preferencias. En [Seguridad](SECURITY.md#informar-de-un-problema-de-seguridad) se explica a qué puede acceder.

## Más

[Manual](docs/manual.md) · [Contribuir](CONTRIBUTING.md#en-español) · [GPL-3.0](LICENSE)
