<p align="right">
  <a href="README.md">English</a> · <strong>Español</strong>
</p>

<p align="center">
  <img src="assets/hero.png" alt="Espacio de trabajo en midterm: barra lateral de agentes a la izquierda, tarjeta de Claude Code verificando un cambio con herramientas MCP de midterm, tarjeta de terminal con bloques de comandos y chips de git, y vista previa en vivo en el navegador WebKit integrado" />
</p>

<h1 align="center">midterm</h1>

<p align="center">
  <strong>La terminal nativa hecha para programar con agentes de IA.</strong><br />
  Rápida, ligera y local: 0 % de CPU en reposo, ~3 MB de memoria propia, sin Electron, sin cuenta y sin telemetría.
</p>

<p align="center">
  <a href="#por-qué-midterm">Funciones</a> ·
  <a href="#instalar">Instalar</a> ·
  <a href="#atajos-esenciales">Atajos</a> ·
  <a href="#configuración">Configuración</a> ·
  <a href="#documentación">Documentación</a>
</p>

---

**midterm** es una terminal nativa escrita en Rust sobre el núcleo de Alacritty — con Metal en macOS, Vulkan en Linux y WSL2, y Direct3D 12 en Windows. Reúne tus agentes de programación, bloques de comandos, diffs de git, servidores locales y un navegador integrado en un solo espacio limpio y pensado para el teclado.

## Por qué midterm

### Hecha para programar con agentes de IA

- **Empieza por lo que quieres hacer.** Al abrirla, escribe (o dicta por voz en macOS, con el reconocimiento de voz de Apple) lo que necesitas, adjunta ficheros, elige carpeta reciente, agente y modelo, y se pone en marcha. O abre una terminal de siempre.
- **Todos tus agentes en una barra lateral.** Sigue todos los agentes abiertos en tus ventanas y espacios agrupados por proyecto, con búsqueda al instante (`⇧⌘F`), filtros (*Todos*, *Esperando*, *Trabajando*), cuota de las cuentas con sesión iniciada y conversaciones archivadas. Reconoce **20 agentes** de serie con sus logos SVG oficiales y detección por proceso: Claude Code, Codex, Antigravity, Gemini CLI, GitHub Copilot CLI, opencode, Amp, Grok Build, Qwen Code, Kiro, Mistral Vibe, Goose, Cline, Kimi, Junie, Kilo Code, MiniMax CLI, Pi, Hermes Agent y OpenClaw.
- **Entérate al segundo cuando uno te necesita.** Indicadores de estado en vivo (soporte completo de `OSC 7501` en Claude Code: trabajando, subagentes, permisos pendientes y duración del turno), tarjetas en la ventana, avisos nativos del sistema y rebote en el Dock. Pulsa `⌘J` desde cualquier sitio para saltar al agente que te espera.
- **Tus agentes ven lo mismo que tú (MCP integrado).** Los agentes que corren dentro de midterm pueden leer otros paneles (`list_panes`, `read_pane`) y usar el navegador integrado (`browser_navigate`, `browser_snapshot`, `browser_click`, `browser_fill`, `browser_screenshot`, `browser_console`, `browser_network`, `browser_eval` y más) para comprobar sus propios cambios. Por defecto, Midterm registra su servidor MCP en Claude Code, Codex, Grok Build, Antigravity, Copilot CLI, opencode y Pi. El navegador conserva tus sesiones iniciadas, así que un agente engañado por una página podría actuar en los sitios donde has entrado. Desactiva **Herramientas MCP** en Preferencias para bloquear el acceso. Las herramientas del navegador requieren macOS.
- **Estadísticas locales.** Midterm lee tus registros locales para mostrarte el consumo de tokens, mapas de actividad, modelos, proyectos y coste equivalente a precio de API (`⇧⌘U`). Esos registros se quedan en tu equipo.
- **Cuotas y actualizaciones.** Para mostrar la cuota disponible en la barra lateral, Midterm puede consultar a los agentes configurados y a sus proveedores. Los agentes instalados también ejecutan su propia orden de actualización en segundo plano. Ambas funciones están activadas por defecto. Puedes desactivar **Cuotas de los agentes** y **Agentes al día** por separado en Preferencias.

### Espacio de trabajo, navegador y herramientas de código

- **Espacios y tarjetas autoajustables.** Cada pestaña es un espacio de tarjetas redondeadas que se reparten el espacio solas. Arrastra sus cabeceras para recolocarlas, redimensiona o pliega paneles en tiras verticales, amplía (`⇧⌘↩`), haz flotar cualquier panel (`⌥⌘F`) y deshaz cierres accidentales (`⌘Z`).
- **Navegador WebKit integrado y PiP (macOS).** Arranca un servidor (`npm run dev`, `vite`, `cargo run`…) y ábrelo junto al terminal en un `WKWebView` nativo (0 MB añadidos al `.app`, frente a ~250 MB de Chromium). Selecciona elementos del DOM para enviarlos directos al prompt del agente, y sigue sesiones de `agent-browser` en un visor flotante Picture-in-Picture.
- **Cambios de git y vista previa de ficheros (Quick Peek).** Pulsa `⌘E` (o haz clic en el chip de rama o cambios del prompt) para abrir un panel virtualizado de `git diff` con resaltado de sintaxis, diferencias por palabra y edición en línea. Pasa el ratón por cualquier ruta en la salida del terminal para previsualizar código, miniaturas de Quick Look (imágenes, PDFs…) o carpetas; haz clic para editar en línea o entrar con `cd`.
- **Ficheros del proyecto.** Pulsa `⇧⌘E` para recorrer el proyecto del panel activo en la barra lateral: un árbol que sigue la carpeta del terminal en el que estás, con el logo de la tecnología de cada fichero y su estado en git (lo que acaba de tocar tu agente aparece mientras lo hace). Haz clic para abrir un fichero en el editor integrado, arrástralo a un terminal o al prompt de un agente para pegar su ruta, o busca en todo el proyecto por nombre.
- **Paneles inteligentes.** Paneles dedicados para **Agentes** (`⇧⌘A`), **Puertos** (`⇧⌘L` — detecta Vite, Next.js, Astro y te deja abrir o parar servidores) y **Procesos** (`⇧⌘M` — monitor en vivo de CPU/RAM enlazado al panel que lanzó cada proceso).

### Una terminal rápida y moderna

- **Bloques de comandos y prompt propio.** Cada comando y su salida forman un bloque seleccionable con duración y código de salida (`⌘↑` / `⌘↓`, `⌘C` copia la salida entera). El prompt de chips muestra carpeta, logo de la tecnología del proyecto, rama de git y cambios sin necesitar Nerd Font (o usa `prompt = "shell"` para mantener Starship, Powerlevel10k, etc.).
- **Edición tipo editor.** Haz clic en cualquier punto del comando para mover el cursor, acepta sugerencias en línea estilo fish (`⇥` / `→`), recorre tu historial de zsh de forma interactiva (`↑`) o abre la paleta de comandos e historial difuso (`⌘P`).
- **Vuelve donde lo dejaste.** Ventanas, espacios, tarjetas, historial visual y conversaciones de Claude Code (`claude --resume`) se restauran solos al volver a abrir midterm.

### Control remoto y modo directo

- **Control desde el móvil.** Escanea un código QR para supervisar y controlar tus agentes y terminales desde el teléfono por 4G o desde cualquier red: aprueba o rechaza permisos con un toque, lee la pantalla en directo, encola mensajes y recibe avisos Web Push cuando no estás delante del equipo. Los mensajes van cifrados de punta a punta (`AES-256-GCM`) entre tu equipo y el móvil. Por defecto pasan por un Worker de Cloudflare que mantiene el responsable de Midterm: ve los datos de conexión, pero no el contenido. También sirve la web del móvil, así que úsalo solo si te fías de él o [aloja el tuyo](remote/README.md). Está apagado hasta que lo enciendes.
- **Modo directo.** Pensado para grabaciones, demos y directos: tapa claves de API, JWTs, volcados de `.env` y claves privadas en la salida, diffs y vistas previas; agranda la tipografía; y muestra en pantalla las teclas que pulsas ocultando contraseñas.

### Ingeniería nativa

- **Rust + Metal / Vulkan / Direct3D 12 + núcleo de Alacritty.** Sin Electron, sin cuenta y sin telemetría. **0 % de CPU en reposo**, **~3 MB** de memoria propia, descarga de **~3,8 MB** en ZIP para macOS.

## Compatibilidad por sistema

| Capacidad | macOS (27+) | Linux (Wayland / X11) y WSL2 | Windows |
| --- | :---: | :---: | :---: |
| Terminal | Sí | Sí | ConPTY |
| Bloques de comandos | zsh y bash | zsh y bash | PowerShell y Git Bash |
| Espacios, tarjetas flotantes, barra de agentes, estadísticas y paneles inteligentes | Sí | Sí | Sí |
| Panel de cambios (git diff), Quick Peek, modo directo y control remoto | Sí | Sí | Sí |
| Herramientas MCP de paneles (`list_panes`, `read_pane`) | Sí | Sí | Sí |
| Renderizado | Metal o CPU | Vulkan (`wgpu`) o CPU | Direct3D 12 o CPU |
| Navegador | WebKit y MCP `browser_*` | Del sistema | Del sistema |
| Dictado por voz y desenfoque del fondo | Sí | — | — |

El prompt propio de Midterm y las sugerencias del historial requieren zsh. Consulta los detalles de [Linux y WSL](docs/linux.md) y [Windows](docs/windows.md).

## Instalar

### macOS

Necesitas **macOS 27 o posterior** en **Apple Silicon (`arm64`)**. Descarga `Midterm-<versión>-macos-arm64.zip` de [GitHub Releases](https://github.com/midudev/midterm/releases/latest) (firmado con Developer ID y notarizado por Apple), descomprímelo y mueve **Midterm.app** a `/Applications`. Puedes verificar la descarga con su archivo `.sha256` (`shasum -a 256 -c Midterm-*-macos-arm64.zip.sha256`).

<details>
<summary><strong>Compilar desde el código (macOS)</strong></summary>

Necesitas [Rust](https://rustup.rs) (1.90+) y las herramientas de línea de comandos de Xcode (`xcode-select --install`):

```sh
git clone https://github.com/midudev/midterm && cd midterm
./scripts/install.sh
```

Se instala en `/Applications/Midterm.app`. Para actualizarla más adelante, ejecuta `git pull && ./scripts/install.sh`.

</details>

### Windows

Funciona en **Windows 10 (1809 o posterior) y Windows 11**. Descarga el instalador `.msi` o el ejecutable portátil `.exe` de [GitHub Releases](https://github.com/midudev/midterm/releases/latest). Elige **x64** para Intel o AMD y **ARM64** para Windows en ARM. Las [sumas SHA-256 llevan firma OpenPGP](docs/windows.md#comprobar-la-descarga). Los binarios no llevan firma Authenticode.

Pulsa `Ctrl+Mayús+P` y elige PowerShell, CMD, Git Bash o WSL. Para cambiar el perfil por defecto, añade por ejemplo `shell = "git-bash"` a `%APPDATA%\midterm\config.toml`. Puedes usar Midterm sin instalar WSL.

### Linux y WSL2

Funciona en **X11**, **Wayland** y **WSL2** (con WSLg) en `x86_64` y `arm64` (glibc 2.35+: Ubuntu 22.04+, Debian 12+, Fedora 36+, openSUSE Tumbleweed, Arch).

Hay repositorios firmados en `pkg.midudev.com` para recibir actualizaciones desde el gestor de paquetes de tu distribución. Antes de confiar en la clave de firma, comprueba que su huella es `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F`:

<details>
<summary><strong>Debian, Ubuntu y WSL (apt)</strong></summary>

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://pkg.midudev.com/midterm/midterm.gpg | sudo tee /etc/apt/keyrings/midterm.gpg >/dev/null
gpg --show-keys --fingerprint /etc/apt/keyrings/midterm.gpg   # compárala con la de arriba
echo "deb [signed-by=/etc/apt/keyrings/midterm.gpg] https://pkg.midudev.com/midterm/deb stable main" |
  sudo tee /etc/apt/sources.list.d/midterm.list
sudo apt update && sudo apt install midterm
```

</details>

<details>
<summary><strong>Fedora y RHEL 10 (dnf)</strong></summary>

```sh
sudo curl -fsSL -o /etc/yum.repos.d/midterm.repo https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo dnf install midterm   # compara la huella antes de aceptar la clave
```

</details>

<details>
<summary><strong>openSUSE (zypper)</strong></summary>

```sh
sudo zypper addrepo -f https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo zypper install midterm   # compara la huella antes de aceptar la clave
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
<summary><strong>Compilar desde el código (Linux / WSL)</strong></summary>

Necesitas Rust 1.90 o posterior y las cabeceras de desarrollo de `fontconfig`, `FreeType` y `OpenSSL`:

```sh
sudo apt install build-essential pkg-config libfontconfig-dev libfreetype-dev libssl-dev
git clone https://github.com/midudev/midterm && cd midterm
./scripts/install-linux.sh
```

Se instala en `~/.local`.

</details>

También tienes paquetes sueltos `.deb`, `.rpm`, `.pkg.tar.zst`, `AppImage` y `.tar.gz` (con sumas firmadas en `SHA256SUMS.asc`) en [Releases](https://github.com/midudev/midterm/releases).

## Atajos esenciales

> En Windows, Linux y WSL, `Ctrl+Mayús` sustituye a `⌘`, `Ctrl+Mayús+Alt` a `⇧⌘` y `Ctrl+Alt` a `⌥⌘` / `⌃⌘`.

| Atajo | Acción |
| --- | --- |
| `⌘T` / `⌘D` | Nuevo espacio / nueva tarjeta de terminal en el espacio actual |
| `⌥⌘D` / `⇧⌘D` | Dividir a la derecha / hacia abajo |
| `⇧⌘↩` / `⌥⌘F` | Ampliar tarjeta / hacer flotar tarjeta |
| `⌘Z` *(sobre la barra de pestañas)* | Reabrir la última tarjeta o espacio cerrado |
| `⌘J` | Ir al agente que te necesita |
| `⇧⌘F` | Buscar agentes en la barra lateral |
| `⌘P` | Paleta de comandos e historial difuso |
| `⌘E` | Panel de cambios de git |
| `⇧⌘E` | Ficheros del proyecto en la barra lateral |
| `⇧⌘A` / `⇧⌘L` / `⇧⌘M` | Paneles de Agentes / Puertos / Procesos |
| `⇧⌘U` | Uso de los agentes |
| `⌘↑` / `⌘↓` | Bloque de comandos anterior / siguiente (`⌘C` copia la salida) |
| `↑` *(en el prompt)* | Menú interactivo de historial |
| `⌘,` / `⌘⌥,` | Preferencias / editar `config.toml` |

## Configuración

Abre Preferencias con `⌘,` en macOS o `Ctrl+Mayús+,` en Linux y Windows. La configuración se guarda en `~/.config/midterm/config.toml` en macOS y Linux y en `%APPDATA%\midterm\config.toml` en Windows.

```toml
language = "es"              # "en" | "es"
theme = "dark"               # system, dark, light, dracula, nord, one-dark,
                             # tokyo-night, catppuccin-mocha/latte, gruvbox-dark/light
font_size = 13.0
prompt = "midterm"           # "midterm" (chips) | "shell" (mantener tu prompt)
check_updates = true         # buscar nuevas versiones de Midterm en GitHub
update_agents = true         # permitir que cada agente ejecute su propia actualización
agent_quotas = true          # consultar a los proveedores la cuota disponible
agent_tools = true           # registrar MCP y permitir el acceso a otros paneles
restore_session = true       # guardar sesiones e historial de pantalla en este equipo
stream_mode = false          # tapa secretos reconocidos, agranda el texto y enseña las teclas
```

Consulta el [manual](docs/manual.md#configuración) para ver todas las opciones. Midterm busca versiones nuevas al arrancar y cada seis horas. Tú decides cuándo instalar. En macOS comprueba la firma Developer ID y la evaluación de Gatekeeper. En Windows y Linux verifica la firma del manifiesto con `gpgv` y la suma del paquete. Sin verificador abre la página de la versión. En Linux, si usas un gestor de paquetes, actualiza desde él.

## Documentación

- [Seguridad](SECURITY.md#informar-de-un-problema-de-seguridad) — avisos privados, permisos y verificación de descargas
- [Manual](docs/manual.md) — todas las funciones, atajos, integración con la shell y referencia de `config.toml`
- [Windows](docs/windows.md) — perfiles de terminal, instalador, versión portátil y pruebas
- [Linux y WSL](docs/linux.md) — repositorios firmados, paquetes sueltos, atajos en Linux, diferencias y pruebas en WSL2
- [Desarrollo](docs/desarrollo.md) — compilar, probar, script de vigilancia y cómo está hecha por dentro
- [Relé de control remoto](remote/README.md) — protocolo de cifrado de punta a punta y cómo desplegar tu propio Worker
- [Banco de pruebas](scripts/bench/README.md) — mediciones de memoria, caudal y CPU

## Contribuir

Se agradecen los avisos de errores, las ideas y los PR, en español o en inglés. Empieza por la [guía para contribuir](CONTRIBUTING.md#en-español).

## Licencia

Ejecuta `midterm --licenses` para consultar sin conexión las licencias de la aplicación, sus recursos y [sus dependencias](assets/THIRD-PARTY-NOTICES.txt). También funciona con el ejecutable portátil de Windows. En Wayland, la fuente de reserva del título de la ventana es [Cantarell](assets/fonts/LICENSE-Cantarell.txt).

[GPL-3.0](LICENSE): puedes usarla, estudiarla, cambiarla y repartirla, y si repartes una versión cambiada, debe llevar su código bajo la misma licencia. El [catálogo de Material Icon Theme](assets/file-icons/LICENSE) se distribuye con licencia MIT. La fuente Hack incluida lleva la suya ([`assets/fonts/LICENSE-Hack.md`](assets/fonts/LICENSE-Hack.md)), y los datos de evaluación de terceros en `model/data/external` siguen lo indicado en [`model/data/README.md`](model/data/README.md).
