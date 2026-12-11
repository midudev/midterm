<p align="center">
  <img src="assets/hero.png" alt="midterm: un terminal con bloques de comandos y, al lado, el panel de cambios de git" />
</p>

<h1 align="center">midterm</h1>

<p align="center">
  La terminal para macOS hecha para programar con agentes.<br />
  Nativa, rápida y ligera: 0 % de CPU en reposo y ~3 MB de memoria propia.
</p>

## Por qué midterm

- **Empieza por lo que quieres hacer.** Al abrirla, escribe o dicta lo que necesitas, elige agente (Claude Code, Codex, Grok…) y carpeta, y se pone en marcha. O abre una terminal de siempre.
- **Tus agentes, a la vista.** Cada pestaña lleva el logo del agente que corre en ella, y midterm te avisa cuando uno te necesita o termina. `⌘J` te lleva a él.
- **Ven lo mismo que tú.** Tus agentes pueden leer los otros paneles y usar el navegador integrado para comprobar sus cambios. Sin configurar nada.
- **Un navegador al lado.** Arranca un servidor (`npm run dev`) y la página se abre sola junto al terminal.
- **Cada comando, un bloque.** Su salida, cuánto tardó y si falló, a un clic. `⌘C` copia la salida entera.
- **Git sin salir.** El prompt enseña la rama y los cambios, y `⌘E` abre el diff con resaltado de sintaxis.
- **Escribe como en un editor.** Clic para mover el cursor, sugerencias de tu historial y `↑` para buscar en él.
- **Vuelve donde lo dejaste.** Ventanas, pestañas y paneles se restauran al abrir, y las conversaciones de Claude Code se reanudan solas.
- **Modo directo.** Para grabar o emitir: tapa claves y contraseñas, agranda el texto y enseña las teclas que pulsas.

Sin cuenta, sin telemetría y sin Electron: Rust, Metal y el núcleo de Alacritty.

## Instalar

Necesitas macOS 27 o posterior, [Rust](https://rustup.rs) y las herramientas de Xcode (`xcode-select --install`).

```sh
git clone https://github.com/midudev/midterm && cd midterm
./scripts/install.sh
```

Se instala en `/Applications/Midterm.app`. Para actualizarla, `git pull` y el mismo comando.

**En Linux y WSL2** (X11 o Wayland; en WSL, con WSLg) se instala y se actualiza con apt, dnf, zypper o pacman desde los repositorios de `pkg.midudev.com`, o con los paquetes sueltos, el AppImage o el `.tar.gz` de [Releases](https://github.com/midudev/midterm/releases). Para compilarlo hacen falta Rust y las cabeceras de fontconfig, FreeType y OpenSSL; se instala en `~/.local` con `./scripts/install-linux.sh`. Allí Ctrl+Mayús hace de `⌘` y no hay navegador integrado ni dictado: ver [`docs/linux.md`](docs/linux.md).

## Lo esencial

| Atajo | Acción |
|---|---|
| `⌘T` / `⌘D` | Nuevo espacio / nueva ventana |
| `⌘P` | Paleta de comandos e historial |
| `⌘E` | Cambios de git |
| `⌘J` | Ir al agente que te necesita |
| `⌘↑` / `⌘↓` | Bloque anterior / siguiente |
| `⌘,` | Preferencias |

## Más

- [Manual](docs/manual.md): todas las funciones, los atajos y las opciones de `config.toml`.
- [Desarrollo](docs/desarrollo.md): compilar, probar y cómo está hecha por dentro.

## Licencia

[GPL-3.0](LICENSE): puedes usarla, estudiarla, cambiarla y repartirla, y si repartes una versión cambiada, con su código y con la misma licencia. La fuente Hack lleva la suya ([`assets/fonts/LICENSE-Hack.md`](assets/fonts/LICENSE-Hack.md)), y los datos de terceros de `model/data/external`, la que indica [`model/data/README.md`](model/data/README.md).
