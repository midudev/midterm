# Desarrollo

## Compilar e instalar

Necesitas Rust (`curl https://sh.rustup.rs -sSf | sh`) y las Command Line Tools de Xcode (`xcode-select --install`).

```sh
./scripts/bundle.sh                 # compila y crea target/Midterm.app
cp -R target/Midterm.app /Applications/
```

O directamente `./scripts/install.sh`, que compila e instala (o actualiza) `/Applications/Midterm.app`.

## Mientras desarrollas

| Para qué | Comando | Resultado |
| --- | --- | --- |
| Probar un cambio cuanto antes | `cargo fast` | `target/fast/midterm` |
| Usar la app durante el desarrollo | `cargo run --profile dev-fast` | `target/dev-fast/midterm` |
| Compilar con las optimizaciones locales | `cargo build --release` | `target/release/midterm` |
| Medir el binario de distribución | `cargo build --profile production` | `target/production/midterm` |

`cargo fast` deja sin optimizar el crate principal. Conserva las dependencias optimizadas y la caché incremental entre ejecuciones. Para usar la terminal a diario, `dev-fast` también optimiza el código de la app. Cada perfil guarda su propia caché. Mantén el mismo perfil al editar para aprovecharla.

Las compilaciones locales en `release` usan ThinLTO para paralelizar la optimización. Los paquetes de macOS y Linux usan `production` con LTO completa y una sola unidad de generación de código.

Usa `cargo test` para las pruebas del paquete principal y `cargo test --workspace` para incluir también los demás crates y, en macOS, la prueba con WebKit real. Para medir cuánto tardan los tests, repite el comando sin cambios y separa el tiempo de compilación (`Finished`) del de ejecución (`test result`). Usa `--profile production` para medir el rendimiento o el tamaño de lo que se publica.

**Mientras desarrollas**, `./scripts/watch.sh start` deja un LaunchAgent que reinstala la app con `dev-fast` cada vez que cambia el código, los recursos o la configuración de compilación (también tras reiniciar el Mac). El vigilante usa FSEvents y agrupa los guardados próximos. Si vuelves a editar durante la compilación, compila otra vez al terminar. Avisa cuando acaba o si falla. Si Midterm está abierta no se cierra: la versión nueva se usa al reabrirla. `./scripts/watch.sh stop` lo desactiva, `status` dice si está activo y `log` muestra la salida. Sin argumentos vigila en primer plano.

Con `./scripts/test-watch.sh` puedes probar los guardados en ráfaga y durante una compilación sin tocar la app instalada. Las pruebas de rendimiento y memoria se describen en [`scripts/bench/README.md`](../scripts/bench/README.md).

**Otros sistemas.** midterm funciona también en Linux y WSL2. Lo que cambia de un sistema a otro tiene una fachada con la interfaz común (`notify.rs`) y un fichero por sistema (`notify/macos.rs`, `notify/linux.rs`) del que solo se compila el suyo; lo que necesita `unsafe` va en `crates/ffi`. Qué cambia en Linux, los atajos, cómo instalarlo y probarlo, y lo que falta: [`docs/linux.md`](linux.md).

## Web de presentación

La carpeta [`web/`](../web/) contiene el sitio estático en inglés y español. Abre `web/index.html` o `web/es.html`, o usa `python3 -m http.server 4182 --bind 127.0.0.1 --directory web` y visita [localhost](http://127.0.0.1:4182/). No necesita instalar paquetes.

Ejecuta `./scripts/web.sh` con Pandoc después de cambiar los manuales en Markdown, las instrucciones de Linux, la plantilla `scripts/manual.html` o la lista de agentes de las portadas. Regenera `web/manual.html` y `web/manual.es.html` y actualiza las copias de la licencia y la captura principal.

Los títulos de nivel 3 agrupan las funciones por tema y los de nivel 4 crean desplegables. En ambos Markdown, `<!-- agents -->` indica qué párrafo sustituir por los logos y nombres de la portada.

## Cómo está hecho

| Fichero | Qué hace |
|---|---|
| `pane.rs` | PTY y shell (hilos de lectura y escritura bloqueantes), estado del terminal |
| `agents.rs` | Qué agente corre en un panel: el grupo de procesos en primer plano del PTY y el ejecutable y los argumentos de cada proceso (`KERN_PROCARGS2`) |
| `logos.rs` | Logos de los agentes: trazados SVG, relleno con antialiasing, degradados y desenfoque gaussiano |
| `scanner.rs` | Intercepta OSC 133 y marca el prompt dentro de la propia rejilla; recoge el estado de Claude Code (OSC 7501) y el progreso (OSC 9;4); reconoce XTVERSION para contestarla |
| `blocks.rs` | Reconstruye los bloques a partir de esas marcas y detecta enlaces |
| `renderer.rs` | El frame (rectángulos y glifos instanciados, en capas) y la caché de glifos, con atlas que crecen bajo demanda. Lo pinta `renderer/soft.rs` por CPU y lo enseña `renderer/macos.rs` (Metal y Core Animation) o `renderer/linux.rs` (softbuffer) |
| `font.rs` | Fuentes vía `crossfont` (CoreText en macOS, fontconfig y FreeType en Linux) y reserva automática para emoji y CJK |
| `boxdraw.rs` | Caracteres de caja y bloque dibujados a mano |
| `diff.rs` | Pide los cambios a `git` en paralelo, parsea el diff y calcula las palabras que cambian |
| `diffview.rs` | Panel de cambios: filas virtualizadas, cabecera fija, contexto desplegable, teclado y ratón |
| `filetree.rs` | Ficheros del proyecto para la barra lateral: carpetas, `git status` y `check-ignore` en otro hilo, la lista para el buscador y el logo de cada fichero. La vista es `sidebar/tree.rs` |
| `syntax.rs` | Resaltado de sintaxis mínimo por líneas (el estado entre líneas cabe en un byte) |
| `draw.rs` | Construye cada frame: paneles, bloques, pestañas, buscador y paleta |
| `peek.rs` | Vista previa de ficheros: encuentra la ruta bajo el ratón, lee su contenido en otro hilo y dibuja la tarjeta |
| `quicklook.rs` | Miniaturas de Quick Look e iconos del Finder (QuickLook, CoreGraphics y LaunchServices, sin dependencias nuevas) |
| `history.rs` | Menú de historial de `↑`: lee lo escrito tras `133;B`, junta historial y sesión, y lo dibuja |
| `prefs.rs` | Panel de Preferencias y guardado de cada opción en `config.toml` |
| `themes.rs` | Temas incluidos y apariencia del sistema |
| `app.rs` | Ventana, teclado, ratón, pestañas, paneles y acciones |
| `app/windows.rs` | Varias ventanas en el mismo proceso: la del evento en curso usa los campos de `App` y las demás guardan los suyos aparte |
| `app/native/` | Lo que la ventana hace distinto en cada sistema: cómo se crea, ampliar, la barra de título |
| `menu.rs` | Los menús y sus atajos, comunes: en macOS, la barra de menús (`menu/macos.rs`); en Linux, los atajos (`menu/linux.rs`) |
| `os/` | Preguntas al sistema sin `unsafe`: idioma, «reducir movimiento», tiempo sin usar el equipo, modificadores y cómo se escriben los atajos |
| `app/tabdrag.rs` | Arrastrar pestañas: reordenar, llevar a otra ventana, sacar a una nueva o soltar como columna |
| `smart.rs` | Paneles inteligentes (agentes, puertos y procesos): filas, botones, teclado, avisos en la ventana y botones de la barra |
| `smart/procview.rs` | Vista del panel de procesos: columnas, orden, filtro y parar |
| `app/smartglue.rs` | Los paneles inteligentes dentro de la App: como hojas del árbol de paneles, sus datos de todas las ventanas y los avisos |
| `agentstatus.rs` | Estado de cada agente (OSC 7501 o, si no lo cuenta, por su salida) |
| `ports.rs` | Puertos en escucha con `ffi::proc` (sin `lsof`), su proceso y carpeta, y si hablan HTTP (título y framework) |
| `web.rs` | El navegador (`web/macos.rs`): `WKWebView` cargado con `dlopen` y creado al usarlo, con clases de Objective‑C hechas en tiempo de ejecución (atajos, foco y avisos de navegación). En Linux no hay (`web/linux.rs`) |
| `webpane.rs` | El panel del navegador: la barra (atrás, adelante, recargar, la dirección editable) y el aviso cuando no carga |
| `app/webglue.rs` | El navegador dentro de la App: la página encima de cada panel tras cada frame, el foco, y los servidores de los terminales que se abren solos |
| `procs.rs` | Tus procesos con `ffi::proc` (libproc en macOS, `/proc` en Linux): CPU por diferencia entre lecturas, memoria, arranque, puertos, y la CPU y memoria de la máquina |
| `redact.rs` | Modo directo: encuentra los secretos de una línea, de un fichero o de la rejilla visible (juntando las filas partidas), sin expresiones regulares |
| `keycast.rs` | Modo directo: el visor de las teclas pulsadas, con su fundido |
| `app/procglue.rs` | El panel de procesos dentro de la App: lecturas mientras se ve, filas con la pestaña que los lanzó y pararlos |
| `notify.rs` | Avisos: del Centro de notificaciones en macOS (UserNotifications por el runtime de Objective‑C, sin dependencias), `notify-send` en Linux y avisos de Windows en WSL |

El truco de los bloques: al recibir `133;A`, midterm abre un hipervínculo OSC 8 interno (`midterm:<id>`), que se cierra al ejecutar el comando. Así las celdas del prompt llevan la marca, que se mueve con el texto al hacer scroll, al redimensionar (reflow) y al salir del historial. No hay que llevar la cuenta de números de línea.

Para medir la memoria propia: `cargo run --profile production --features memstats`.

## Publicar una versión (macOS y Homebrew)

La firma con *Developer ID Application* y la notarización de Apple se hacen en el Mac: ni el certificado ni las credenciales de `notarytool` salen del llavero.

- `./scripts/release.sh --dry-run` (o `./scripts/package-macos.sh`): compila `Midterm.app` en release, la firma con hardened runtime y [`assets/entitlements.plist`](../assets/entitlements.plist), la notariza con el perfil de llavero `MIDTERM_NOTARY_PROFILE` (por defecto `midulive`), la grapa y deja `target/dist/Midterm-X.Y.Z-macos-arm64.zip` y su `.sha256`.
- `./scripts/release.sh X.Y.Z`: actualiza la versión en `Cargo.toml`, `Cargo.lock` y `assets/Info.plist`, empaqueta y notariza la app, sube el commit con la etiqueta `vX.Y.Z` (lo que dispara `.github/workflows/linux-packages.yml` para los paquetes de Linux) y sube el `.zip` de macOS al borrador de la release en GitHub.
- `./scripts/release.sh --publish X.Y.Z`: cuando terminen los paquetes de Linux (o con `--macos-only`), publica la release en GitHub (disparando `.github/workflows/linux-repo.yml` para `pkg.midudev.com`) y actualiza `Casks/midterm.rb` en `midudev/homebrew-tap` a partir de [`assets/homebrew/midterm.rb`](../assets/homebrew/midterm.rb). Si la release ya estaba publicada, `./scripts/release.sh --tap X.Y.Z` actualiza solo el tap.
