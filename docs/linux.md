# Linux y WSL

midterm funciona en Linux, con X11 o Wayland, y en WSL2, donde la ventana llega por WSLg. Cada sistema compila solo lo suyo: el binario de macOS no lleva nada de Linux (ni sus dependencias) y el de Linux no lleva nada de Apple.

## Instalarlo

### Con el gestor de paquetes

Hay repositorios firmados para apt, dnf, zypper y pacman en `https://pkg.midudev.com/midterm`, para x86_64 y arm64: se instala una vez y las versiones nuevas llegan con las actualizaciones del sistema. Valen en las distribuciones con glibc 2.35 o posterior (Ubuntu 22.04, Debian 12, Fedora 36, openSUSE Tumbleweed, Arch y las de después; RHEL 9 y sus clones no, que tienen la 2.34).

Debian, Ubuntu y WSL:

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://pkg.midudev.com/midterm/midterm.gpg | sudo tee /etc/apt/keyrings/midterm.gpg >/dev/null
echo "deb [signed-by=/etc/apt/keyrings/midterm.gpg] https://pkg.midudev.com/midterm/deb stable main" |
  sudo tee /etc/apt/sources.list.d/midterm.list
sudo apt update && sudo apt install midterm
```

Fedora (y RHEL 10):

```sh
sudo curl -fsSL -o /etc/yum.repos.d/midterm.repo https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo dnf install midterm
```

openSUSE:

```sh
sudo zypper addrepo -f https://pkg.midudev.com/midterm/rpm/midterm.repo
sudo zypper install midterm
```

Arch:

```sh
curl -fsSL https://pkg.midudev.com/midterm/midterm.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key D2757C92046F49C9C3C24C8A718F01D0243D776F
printf '\n[midterm]\nServer = https://pkg.midudev.com/midterm/arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu midterm
```

Al instalar por primera vez, dnf y zypper piden aceptar la clave: tiene que ser la de la huella `D275 7C92 046F 49C9 C3C2  4C8A 718F 01D0 243D 776F` («Midterm packages <miduga@gmail.com>»). Con apt, compruébala antes de `apt update`: `gpg --show-keys /etc/apt/keyrings/midterm.gpg` tiene que enseñar esa misma huella. Está también en el repositorio, en [`assets/linux/midterm.asc`](../assets/linux/midterm.asc).

Los paquetes dejan el programa en `/usr/bin/midterm`, la fuente en `/usr/share/midterm/fonts`, la entrada del menú, los iconos y la licencia. Piden fontconfig, FreeType, OpenSSL 3 y xkbcommon; las bibliotecas de Wayland y de X11 van como recomendadas (apt, dnf y zypper las instalan por defecto; en Arch son opcionales y un escritorio ya las tiene). En Arch, que ya va por OpenSSL 4, la 3 llega con `openssl-3`. En WSL la entrada queda en `/usr/share/applications`, que es donde la busca el menú Inicio.

### Sin repositorio

Cada versión deja también en [Releases](https://github.com/midudev/midterm/releases) los mismos paquetes sueltos, un AppImage y un `.tar.gz`, con sus sumas en `SHA256SUMS`, firmadas con la misma clave en `SHA256SUMS.asc`: `gpg --verify SHA256SUMS.asc SHA256SUMS` (con la clave importada) y luego `sha256sum -c SHA256SUMS --ignore-missing`. Para AppImage y el binario portátil, el botón de actualización puede sustituir el ejecutable si tienes permiso de escritura y el sistema incluye `gpgv`. Comprueba la firma y la suma antes de reemplazarlo. Si instalas un paquete del sistema, usa el gestor de tu distribución.

| Fichero | Para | Instalarlo |
|---|---|---|
| `midterm_<v>-1_amd64.deb` | Debian, Ubuntu, WSL | `sudo apt install ./midterm_<v>-1_amd64.deb` |
| `midterm-<v>-1.x86_64.rpm` | Fedora, openSUSE | `sudo dnf install ./midterm-<v>-1.x86_64.rpm` · `sudo zypper install ./…` |
| `midterm-<v>-1-x86_64.pkg.tar.zst` | Arch | `sudo pacman -U midterm-<v>-1-x86_64.pkg.tar.zst` |
| `Midterm-<v>-x86_64.AppImage` | cualquiera | `chmod +x` y ejecutarlo |
| `midterm-<v>-linux-x86_64.tar.gz` | cualquiera | descomprimirlo y ejecutar `bin/midterm` |

En arm64 son los mismos con `arm64` (el `.deb`) o `aarch64` (el resto).

- **AppImage** lleva dentro OpenSSL y usa del sistema todo lo demás. Monta su contenido con FUSE (`fusermount`, del paquete `fuse3`); sin él, `APPIMAGE_EXTRACT_AND_RUN=1 ./Midterm-….AppImage`. No añade nada al menú.
- **`.tar.gz`**: `bin/` y `share/`, como los deja `install-linux.sh`; necesita las mismas bibliotecas que el `.deb` (en Arch, `openssl-3`).

### Desde el código

Usa Rust 1.90 o posterior. El instalador compila con las versiones de `Cargo.lock`.

```sh
sudo apt install build-essential pkg-config libfontconfig-dev libfreetype-dev libssl-dev   # Debian, Ubuntu, WSL
./scripts/install-linux.sh                 # compila y lo instala en ~/.local (PREFIX=… para otro sitio)
```

Para desinstalarlo, ejecuta `./scripts/install-linux.sh --uninstall`. Conserva las sesiones, los datos de usuario y la configuración. Si instalaste con un `PREFIX` personalizado, pasa la misma ruta al desinstalar.

Deja el programa en `~/.local/bin/midterm`, la fuente Hack en `~/.local/share/midterm/fonts` (la busca al lado del binario, en `../share/midterm/fonts`), una entrada en el menú de aplicaciones y el icono.

En WSL, el menú Inicio de Windows (WSLg) solo lee las entradas de `/usr/share/applications` y `/usr/local/share/applications`, y los iconos de `/usr/share/icons` o con su ruta entera (`rdprail-shell/app-list.c` de [weston-mirror](https://github.com/microsoft/weston-mirror)). Por eso el instalador copia además la entrada a `/usr/local/share/applications` (pide la contraseña de sudo) y le pone la ruta del icono.

Al ejecutarse necesita fontconfig, FreeType y OpenSSL, y las bibliotecas de Wayland o las de X11, que carga al arrancar (el mismo binario sirve para los dos). En un WSL recién instalado pueden faltar:

```sh
sudo apt install libwayland-client0 libwayland-cursor0 libxkbcommon0                         # Wayland (WSLg)
sudo apt install libx11-6 libx11-xcb1 libxcursor1 libxrandr2 libxi6 libxkbcommon-x11-0        # X11
```

Si falta alguna, midterm no arranca y lo dice («Failed to load one of xlib's shared libraries»).

Si ves cuadrados en lugar de caracteres chinos, japoneses, coreanos o emojis, instala fuentes que los incluyan y vuelve a abrir Midterm. En Debian, Ubuntu y WSL con estas distribuciones puedes usar `sudo apt install fonts-noto-cjk fonts-noto-color-emoji`.

Al abrir la ventana, midterm busca una GPU con Vulkan mediante wgpu. Si solo encuentra un adaptador por software, faltan los controladores o falla el dispositivo, usa el renderizador por CPU (softbuffer). Vulkan es opcional, también en WSLg.

- `MIDTERM_RENDER=auto` es el comportamiento predeterminado.
- `MIDTERM_RENDER=cpu` evita inicializar Vulkan.
- `MIDTERM_RENDER=gpu` permite probar Vulkan incluso por software (por ejemplo, con Lavapipe). Muestra en stderr el adaptador elegido o avisa si pasa a CPU.
- `MIDTERM_RENDER=verify` compara la actualización por baldosas de la CPU con un repintado completo.

## Lo que cambia en Linux

| Qué | macOS | Linux |
|---|---|---|
| Pintar | Metal para las ráfagas y CPU para los frames sueltos | Vulkan (wgpu) o CPU (softbuffer) según el equipo |
| Parpadeo del cursor e indicadores de actividad | Los anima Core Animation, sin frames | Un frame por cambio. En CPU se repintan solo las baldosas afectadas. El cursor se enciende y apaga sin fundido |
| Menús | Barra de menús | Sus atajos, con Ctrl+Mayús donde macOS lleva ⌘ (ver abajo). El resto está en la paleta (Ctrl+Mayús+P). «Acerca de» abre la página del proyecto |
| Navegador integrado | WKWebView | No hay: los enlaces se abren en el navegador del sistema y las herramientas MCP `browser_*` no se ofrecen a los agentes |
| Ligaduras y modo desplegable | Sí | No |
| Dictado por voz | SFSpeechRecognizer | No hay: el botón del micrófono no aparece |
| Avisos | UserNotifications | `notify-send`, y al pulsar el aviso se va al panel. En WSL, avisos de Windows (PowerShell) |
| Elegir carpeta | `NSOpenPanel` | `zenity` o `kdialog` |
| Portapapeles | `NSPasteboard` (texto, ficheros, imágenes) | Texto, ficheros (`text/uri-list`) e imágenes (`image/png`) vía Wayland (`wl-paste`) o X11 (`xclip`) |
| Tiempo sin usar el equipo (control remoto) | El de toda la sesión | El de midterm: no hay una forma común de saberlo en X11, Wayland y WSLg |
| «Reducir movimiento» | Accesibilidad de macOS | `gsettings` de GNOME |
| Idioma del sistema | `AppleLocale` | `LC_ALL`, `LC_MESSAGES` o `LANG` y, sin ellas, el `LANG` de `/etc/default/locale` o `/etc/locale.conf` |
| Ventana translúcida | Sí | No |
| Al salir | Cierra lo que quede de los paneles (`os/macos/coalition.rs`) | Nada: cerrar cada terminal manda SIGHUP a sus procesos |

### Atajos

La tecla Super la usa el escritorio (y en WSL es de Windows), así que Ctrl+Mayús hace de ⌘, como en las demás terminales de Linux. Ctrl solo sigue siendo del terminal: Ctrl+C, Ctrl+D y los demás llegan a la shell.

| macOS | Linux | Ejemplo |
|---|---|---|
| ⌘ | Ctrl+Mayús (o Super, si el escritorio lo deja pasar) | Ctrl+Mayús+T, nuevo espacio; Ctrl+Mayús+C y +V, copiar y pegar |
| ⇧⌘ | Ctrl+Mayús+Alt | Ctrl+Mayús+Alt+T, nueva sesión de agente |
| ⌥⌘ | Ctrl+Alt | Ctrl+Alt+D, dividir a la derecha |
| ⌃⌘ | Ctrl+Alt; pantalla completa es F11 | Ctrl+Alt+0, igualar paneles |
| ⌘+clic | Ctrl+Mayús+clic | Abrir un enlace |

La traducción está en `os::app_mods` (los modificadores), `menu/desktop.rs` (los atajos de los menús) y `os::key_caps` y `os::key_label`, que escriben los atajos de la interfaz («ctrl ⇧ T», «Ctrl+Shift+T»).

## Dónde va cada cosa

Lo que cambia de un sistema a otro tiene una fachada con la interfaz común y un fichero por sistema, del que solo se compila el suyo:

```rust
// src/notify.rs
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;
```

| Qué | Dónde |
|---|---|
| Código con `unsafe` | `crates/ffi`. Los módulos solo de Apple llevan `#[cfg(target_os = "macos")]` en `lib.rs` y los solo de Linux (`clipboard`, `font`), `#[cfg(target_os = "linux")]`. Los comunes (`proc`) tienen la interfaz en `proc.rs` y una versión por sistema en `proc/macos.rs`, `proc/linux.rs` y `proc/windows.rs` |
| Código de un sistema sin `unsafe` | `crates/platform` (abrir enlaces y carpetas, WSL) y, en la app, `src/os/` (idioma, «reducir movimiento», modificadores, tiempo sin usar, al salir) |
| Ventana | `src/app/native/`: cómo se crea, ampliar, la barra de título |
| Pintar | `src/renderer.rs` (el frame y la caché de glifos), `renderer/soft.rs` (el pintado por CPU, común) y `renderer/macos.rs` y `renderer/desktop.rs` (Linux y Windows) |
| Fuentes | `src/font.rs` y `font/macos.rs` (CoreText), `font/linux.rs` (fontconfig) y `font/windows.rs` (DirectWrite) |
| Menús | `src/menu.rs` (la lista, común) y `menu/macos.rs` (la barra de AppKit) y `menu/linux.rs` (los atajos) |
| Avisos, portapapeles, diálogos, navegador, voz | `src/notify/`, `src/clipboard/`, `src/dialog/`, `src/web/`, `src/voice/`. En Linux, `web/desktop.rs` y `voice/desktop.rs` son de relleno: dicen que no hay (`AVAILABLE = false`) |
| Dependencias de un solo sistema | `[target.'cfg(target_os = "…")'.dependencies]` en cada `Cargo.toml` |

Una función nueva va con la misma firma en todos los sistemas. Si solo tiene sentido en uno, en el otro hace lo razonable (nada, o lo más parecido) en vez de llevar `cfg` a quien la llama.

Las dependencias de wgpu y pollster se declaran solo para Linux. El código de Vulkan y los shaders WGSL están en `src/renderer/linux/`. macOS sigue usando Metal.

## Probarlo

`scripts/linux.sh` lanza cargo en una máquina Ubuntu 24.04 de OrbStack (la versión de WSL por defecto), en arm64. Con `MIDTERM_LINUX_MACHINE=midterm-linux-x86 MIDTERM_LINUX_ARCH=amd64` usa otra en x86_64, la de casi todos los WSL2 (con Rosetta, más lenta). La máquina ve el Mac en las mismas rutas y usa su propia carpeta `target`, así que no pisa la del Mac.

```sh
scripts/linux.sh setup                                    # la primera vez: crea la máquina e instala Rust
scripts/linux.sh test --workspace --locked
scripts/linux.sh run scripts/test-install-linux.sh
scripts/linux.sh clippy --all-targets --features bench
scripts/linux.sh build --profile dev-fast --features bench
scripts/linux.sh run python3 scripts/test-bash.py         # la integración con bash, en un PTY
```

Recién guardado un fichero en el Mac, la máquina a veces lo lee a medias («unclosed delimiter»): basta con repetir.

Para ver la app sin pantalla, en la máquina: `xvfb weston xdotool xclip fonts-dejavu-core` con apt. Con `Xvfb :99` y `DISPLAY=:99` es X11 y xdotool manda teclas de verdad; con `weston --backend=headless --socket=wl-test` y `WAYLAND_DISPLAY=wl-test` es Wayland (el `XDG_RUNTIME_DIR` tiene que ser una ruta corta: la del socket no pasa de 108 bytes). En los dos, `MIDTERM_SCREENSHOT_NOW=ruta.ppm` guarda cada frame y `BENCH_OUT` acepta las órdenes del banco (ver `bench_tick` en `src/app.rs`). La captura se reescribe en cada frame: al copiarla, comprobar que está entera.

### WSL2

El [flujo de Windows](../.github/workflows/windows-checks.yml) prueba la conexión del ejecutable nativo con shells de WSL 1 y 2 en x64. Para probar además la interfaz gráfica del ejecutable de Linux con WSLg en un Mac, WSL2 necesita Hyper-V dentro de la máquina virtual (virtualización anidada). Parallels no la ofrece en Apple silicon, y la de QEMU con HVF (M3 o posterior) es experimental. Probado en diciembre de 2026 con QEMU 11.1: Windows 11 ARM se instala, pero con la virtualización anidada el firmware se queda esperando (se salta con `-boot menu=on,splash-time=0`) y luego Hyper-V se cuelga al arrancar. Hace falta un PC con Windows o una máquina en la nube con virtualización anidada; los runners `windows-2025` de GitHub Actions la tienen y traen WSL2 (con [Vampire/setup-wsl](https://github.com/marketplace/actions/setup-wsl) y `wsl-version: 2`). Para probar la integración gráfica en OrbStack, `scripts/test-wsl.sh` simula WSLg con espacios de red y montajes propios. Así aísla los sockets de X11 del resto de la máquina.

- El núcleo dice `…-microsoft-standard-WSL2`.
- WSLg: weston, el mismo compositor que usa WSLg, con XWayland, `WAYLAND_DISPLAY=wayland-0`, `DISPLAY=:0` y sin D-Bus. El teclado llega por xdotool, como en WSLg llega de Windows.
- Windows: un `/mnt/c/Windows` con `explorer.exe`, `notepad.exe` y `powershell.exe` de mentira, que apuntan cómo se les llama.

```sh
MIDTERM_LINUX_MACHINE=midterm-linux-x86 scripts/linux.sh build --profile dev-fast --features bench
MIDTERM_LINUX_MACHINE=midterm-linux-x86 scripts/linux.sh run scripts/test-wsl.sh
```

Prueba dos casos:

1. Abierto desde Windows Terminal: ventana por Wayland, Windows en el `PATH` y `WSLENV=WT_SESSION:WT_PROFILE_ID:`.
2. Con `appendWindowsPath = false` en `/etc/wsl.conf` y sin `WSL_DISTRO_NAME`: ventana por X11 y los programas de Windows en su sitio de `C:`.

En los dos comprueba:

- Que pinta la ventana y llegan las teclas al terminal.
- Que Ctrl+Alt+, abre la configuración en el Bloc de notas (`\\wsl.localhost\…`).
- Que los enlaces y los ficheros de `C:` van al Explorador con su ruta de Windows, y que «enseñar» usa `/select,`.
- Que el aviso va a PowerShell con el título y el texto en `WSLENV`.

Lo que no puede comprobar sin Windows es lo que hace Windows con todo eso: que se abran el navegador y el Explorador, el aviso de PowerShell y la entrada en el menú Inicio.

## Paquetes y versiones

`scripts/package-linux.sh` hace los cinco paquetes de la arquitectura de la máquina en `target/dist`, con `SHA256SUMS-<arq>`, y copia en ellos `LICENSE` (en `/usr/share/licenses/midterm`; el `.deb`, además, `assets/linux/copyright`). El `.deb`, el `.rpm` y el de Arch salen de un solo `assets/linux/nfpm.yaml` con [nFPM](https://nfpm.goreleaser.com); el AppImage, con linuxdeploy (que mete OpenSSL y apunta el binario a él con RPATH) y appimagetool. Las tres herramientas las baja el script en versiones fijas y comprueba su SHA-256; para subirlas, cambiar la versión y las sumas de las dos arquitecturas.

Hay que compilar en la glibc más antigua que se admite: un binario hecho en Ubuntu 24.04 (glibc 2.39) puede pedir funciones que la 22.04 no tiene. Por eso se hace en un contenedor `ubuntu:22.04`. En el Mac, con OrbStack:

```sh
docker run --rm -v "$PWD:/src:ro" -v midterm-pkg:/work -e CARGO_TARGET_DIR=/work/target ubuntu:22.04 bash -c '
  apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    build-essential pkg-config curl ca-certificates file imagemagick libfontconfig-dev libfreetype-dev libssl-dev libxkbcommon0 >/dev/null
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null && . ~/.cargo/env
  /src/scripts/package-linux.sh'
```

Con `--platform linux/amd64` salen los de x86_64 (con Rosetta, unas dos veces más lento). Se probaron instalándolos en contenedores limpios y abriendo la ventana en Xvfb: el `.deb` en Ubuntu 22.04 y 24.04 y en Debian 12, el `.rpm` en Fedora 43 y openSUSE Tumbleweed, el de Arch, el AppImage y el `.tar.gz`.

### Publicar una versión

Para publicar macOS, Linux y Windows juntos usa [el script de release](desarrollo.md#publicar-una-versión). Con `./scripts/release.sh X.Y.Z` se ejecutan estos pasos.

1. El script sube el commit que actualiza la versión a la rama `release/vX.Y.Z`. Ahí `.github/workflows/packages.yml` compila y prueba los paquetes en x86_64 y arm64 (runners `ubuntu-24.04` y `ubuntu-24.04-arm`, dentro de `ubuntu:22.04`), sin firmarlos. Las pruebas van a la vez, en `linux-checks.yml`.
2. Si todo pasa, sube la etiqueta `vX.Y.Z`. `.github/workflows/release.yml` recoge los paquetes de ese mismo commit, firma los `.rpm` y los de Arch, y los deja con un `SHA256SUMS` común y firmado (`SHA256SUMS.asc`) en la release de la etiqueta, que crea como borrador si no existe. Si la etiqueta no coincide con `Cargo.toml` o falta alguna prueba, no firma nada.
3. El script espera a que se adjunten los paquetes de Linux y [Windows](windows.md) y publica la release. Entonces `.github/workflows/linux-repo.yml` sube los paquetes a los repositorios y desde ese momento les llegan a todos con su gestor. Antes comprueba la firma de `SHA256SUMS` y que cada paquete del bucket esté en unas sumas firmadas (`sums/` en el bucket): uno colado con el token de R2, sin la clave, no llega a los índices. Las marcadas como prerelease no se suben.

Si la release ya existe (por ejemplo, con la app de macOS), le añade los ficheros sin tocar lo demás. `packages.yml` lanzado a mano (Actions → Run workflow) solo deja los paquetes de Linux y Windows como artefactos, sin firmar ni release; `linux-repo.yml` a mano, con una etiqueta, vuelve a subir los paquetes de esa release y rehace los índices (lanzado desde esa etiqueta en *Use workflow from*: el entorno `release` no deja entrar a las ramas).

Los secretos (`PACKAGES_SIGNING_KEY` y los de R2) van en el entorno `release` del repositorio (Settings → Environments), no en los secretos del repositorio: el entorno solo admite las etiquetas `v*` (*Deployment branches and tags*), así que un workflow subido a otra rama no puede leerlos.

### Los repositorios

Están en el bucket R2 `midterm-packages` de la cuenta de Cloudflare de midudev, servido en `pkg.midudev.com` (dominio propio del bucket). Todo cuelga de `midterm/`:

| Ruta | Qué es |
|---|---|
| `midterm.asc`, `midterm.gpg` | la clave pública, en texto y como keyring de apt |
| `deb/` | apt: `dists/stable` con `InRelease` firmado y `Acquire-By-Hash`, `pool/main` con los `.deb` |
| `rpm/midterm.repo`, `rpm/<arq>/` | dnf y zypper: un repositorio por arquitectura, con `repomd.xml` firmado y los `.rpm` firmados |
| `arch/<arq>/` | pacman: `midterm.db` firmada, y cada paquete con su `.sig` |

`scripts/linux-repo.sh update` rehace los índices a partir de la copia del bucket y deja las tres últimas versiones (`KEEP`), para poder volver a una anterior. El workflow baja el bucket, lo actualiza y lo sube en tres pasadas, para que nadie vea a medias un índice nuevo: primero los paquetes, luego los índices (con `Cache-Control: no-cache`, que la caché de Cloudflare no se los quede) y al final borra lo que sobra.

Secretos del entorno de GitHub `release` para firmar y publicar los paquetes

- `PACKAGES_SIGNING_KEY` contiene la clave privada correspondiente a [la clave pública de Midterm](../assets/linux/midterm.asc). Conserva una copia de seguridad y el certificado de revocación fuera del repositorio. Si se compromete, revoca la clave, publica la nueva huella y avisa a los usuarios para que actualicen sus gestores de paquetes.
- `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` y `R2_SECRET_ACCESS_KEY` dan acceso a R2. Limita la lectura y escritura de objetos al bucket de paquetes.

Para probar los repositorios sin publicar nada: `linux-repo.sh sign` y `update` en un contenedor `ubuntu:24.04` con una clave importada (`BASE_URL` cambia la dirección que va en `midterm.repo`), y servir la carpeta con `python3 -m http.server` en una red de Docker. Así se probó instalar la 0.1.0 y actualizar a una 0.1.1 con apt (Ubuntu 24.04, Debian 12), dnf (Fedora 43), zypper (openSUSE Tumbleweed) y pacman (Arch).

## Integración con bash

Necesita bash 4.4 o posterior, por `PS0` y `@P`. Con uno anterior, como el 3.2 de macOS, el panel se abre sin integración (`bash -l`, como antes).

midterm lanza `bash --posix -l` con `ENV` apuntando al script, igual que Ghostty:

1. En modo POSIX, bash solo lee `ENV`.
2. El script sale del modo POSIX y carga `/etc/profile` y tu `~/.bash_profile` (o `~/.bash_login`, o `~/.profile`), como una shell de login.
3. Después pone los ganchos.

No se usa `--init-file` porque el bash de Debian y Ubuntu leería además `/etc/bash.bashrc` por su cuenta, y `/etc/profile` lo volvería a cargar. En modo POSIX el historial por defecto es `~/.sh_history`, así que midterm pasa `HISTFILE` y el script deja de exportarlo.

El script hace lo mismo que el de zsh:

- Las marcas OSC 133: prompt, línea, orden (con su texto si está en el historial) y fin con el código de salida.
- La orden que se reanuda al recuperar la sesión (`MIDTERM_RUN`).
- La tecla privada (CSI 7717 ~) que saca del historial lo que escribe midterm.

No trae el prompt propio, las sugerencias ni el resaltado, que necesitan el editor de zsh.

## Pendiente

- **Navegador integrado**: WebKitGTK (pesa; tendría que ser opcional).
- **Pegar ficheros e imágenes** (`text/uri-list`, `image/png`): copypasta solo da texto.
- **Fundido del cursor**: costaría un frame entero por paso.
- **Cerrar al salir lo que quede de los paneles**: `PR_SET_CHILD_SUBREAPER`.
- **Probado sin pantalla, no en un escritorio**: escala fraccionaria de Wayland, el portapapeles de Wayland y los avisos con un demonio de verdad.
- **Probar en un WSL2 de verdad**: lo que hace Windows (ver «WSL2» arriba).
