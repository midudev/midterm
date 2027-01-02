# Desarrollo

## Compilar e instalar

Necesitas Rust 1.90 o posterior (`curl https://sh.rustup.rs -sSf | sh`) y las Command Line Tools de Xcode (`xcode-select --install`).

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

Las compilaciones locales en `release` usan ThinLTO para paralelizar la optimización. El paquete de macOS usa `production`, con LTO completa (con unidades de código en paralelo en la fase previa). Los de Linux y Windows usan el mismo perfil con ThinLTO, hecha por `lld`, que guarda en `target/lto-cache` lo ya optimizado y solo repite lo que cambia.

La versión está en `[package.metadata]` de `Cargo.toml`. La lee solo el ejecutable, [`src/bin/midterm.rs`](../src/bin/midterm.rs), y se la pasa a la biblioteca (`src/lib.rs`), donde está todo lo demás y se consulta con `crate::version()`. Así, una release compila un fichero de treinta líneas y enlaza. Si la versión estuviera en `[package]` o se leyera desde la biblioteca, habría que compilar el programa entero. Por lo mismo, los crates de `crates/` no llevan versión.

Para probar la aplicación y sus clientes en paralelo, usa Bun 1.5.0 desde la raíz.

```sh
(cd scripts/mcp && bun install --frozen-lockfile)  # la primera vez y si cambia bun.lock
bun scripts/tests.js
```

El comando mide cada grupo y muestra el detalle de los fallos. Añade `--verbose` para ver también las pruebas que pasan. La primera compilación usa un solo proceso de Cargo. Cuando ya existe el directorio `debug`, en macOS se inicia WebKit en paralelo con las pruebas unitarias de Rust.

Para acotar una ejecución, usa `cargo test` para el paquete principal, `cargo test --workspace` para todos los crates y `bun test --parallel=2` para la web, el cliente remoto y MCP. Los dos procesos de Bun permiten probar el formulario de 5000 campos mientras se ejecutan los demás archivos. Para depurar en serie, usa `bun test`. Se excluyen las copias de `target/`, las herramientas descargadas del modelo y sus ejecuciones. Las pruebas de instalación, WSL, el vigilante y la evaluación del modelo se ejecutan por separado.

Para medir cuánto tardan los tests, repite el comando sin cambios y separa el tiempo de compilación (`Finished`) del de ejecución (`test result`). Usa `--profile production` para medir el rendimiento o el tamaño de lo que se publica.

**Mientras desarrollas**, `./scripts/watch.sh start` deja un LaunchAgent que reinstala la app con `dev-fast` cada vez que cambia el código, los recursos o la configuración de compilación (también tras reiniciar el Mac). El vigilante usa FSEvents y agrupa los guardados próximos. Si vuelves a editar durante la compilación, compila otra vez al terminar. Avisa cuando acaba o si falla. Si Midterm está abierta no se cierra: la versión nueva se usa al reabrirla. `./scripts/watch.sh stop` lo desactiva, `status` dice si está activo y `log` muestra la salida. Sin argumentos vigila en primer plano.

Con `./scripts/test-watch.sh` puedes probar los guardados en ráfaga y durante una compilación sin tocar la app instalada. Las pruebas de rendimiento y memoria se describen en [`scripts/bench/README.md`](../scripts/bench/README.md).

**Otros sistemas.** Consulta las guías de [Linux y WSLg](linux.md) y [Windows nativo](windows.md) para compilar y probar cada versión. Una interfaz común como `notify.rs` selecciona el módulo propio del sistema (`notify/macos.rs`, `notify/linux.rs` o `notify/windows.rs`). El código que necesita `unsafe` va en `crates/ffi`.

## Web de presentación

La carpeta [`web/`](../web/) contiene el sitio estático en inglés y español. Abre `web/index.html` o `web/es.html`, o usa `python3 -m http.server 4182 --bind 127.0.0.1 --directory web` y visita [localhost](http://127.0.0.1:4182/). No necesita instalar paquetes. [`web/tour/`](../web/tour/) es un recorrido en inglés por las funciones que avanza con el scroll.

Ejecuta `./scripts/web.sh` con Pandoc después de cambiar los manuales en Markdown, las instrucciones de Linux, la plantilla `scripts/manual.html` o la lista de agentes de las portadas. Regenera `web/manual.html` y `web/manual.es.html` y actualiza las copias de la licencia y la captura principal.

Los títulos de nivel 3 agrupan las funciones por tema y los de nivel 4 crean desplegables. En ambos Markdown, `<!-- agents -->` indica qué párrafo sustituir por los logos y nombres de la portada.

## Cómo está hecho

| Fichero | Qué hace |
|---|---|
| `pane.rs` | PTY y shell (hilos de lectura y escritura bloqueantes), estado del terminal. En Windows, `pane/windows.rs` elige el perfil y `crates/ffi/src/win32/pty.rs` gestiona ConPTY |
| `guard.rs` | Límites entre el parser de ANSI y el emulador: repeticiones y marcas apiladas en una celda |
| `pane/outbox.rs` | Colas con tope de lo que un programa provoca: respuestas del terminal y avisos al hilo principal |
| `agents.rs` | Qué agente corre en un panel: el grupo de procesos en primer plano del PTY y el ejecutable y los argumentos de cada proceso (`KERN_PROCARGS2`) |
| `logos.rs` / `crates/icons` | Iconos de la interfaz, trazados SVG de agentes y tecnologías, rasterizador con antialiasing/degradados/desenfoque y catálogo de ficheros (`midterm-icons`) |
| `scanner.rs` / `crates/scanner` | Intercepta OSC 133 y marca el prompt dentro de la propia rejilla; recoge el estado de Claude Code (OSC 7501) y el progreso (OSC 9;4); reconoce XTVERSION para contestarla (`midterm-scanner`) |
| `blocks.rs` | Reconstruye los bloques a partir de esas marcas y detecta enlaces |
| `renderer.rs` | El frame (rectángulos y glifos instanciados, en capas) y la caché de glifos, con atlas que crecen bajo demanda. macOS usa Metal y Core Animation. Linux usa Vulkan mediante wgpu (`renderer/linux/gpu.rs`). Windows usa Direct3D 12 (`renderer/windows/gpu.rs` y `crates/ffi/src/win32/d3d12.rs`). Los tres comparten el renderizador por CPU (`renderer/soft.rs`) |
| `font.rs` | Fuentes vía `crossfont` (CoreText en macOS, fontconfig y FreeType en Linux, DirectWrite en Windows) y reserva automática para emoji y CJK |
| `boxdraw.rs` | Caracteres de caja y bloque dibujados a mano |
| `gitsafe.rs` | Git sobre repositorios ajenos: sin hooks, filtros ni órdenes que defina el repo. Toda llamada a git pasa por aquí |
| `diff.rs` | Pide los cambios a `git` en paralelo, parsea el diff y calcula las palabras que cambian |
| `diffview.rs` | Panel de cambios: filas virtualizadas, cabecera fija, contexto desplegable, teclado y ratón |
| `filetree.rs` | Ficheros del proyecto para la barra lateral: carpetas, `git status` y `check-ignore` en otro hilo, la lista para el buscador y el logo de cada fichero. La vista es `sidebar/tree.rs` |
| `syntax.rs` / `crates/syntax` | Resaltado de sintaxis mínimo por líneas (el estado entre líneas cabe en un byte) y análisis sintáctico local con tree-sitter (`midterm-syntax`) |
| `i18n.rs` / `crates/i18n` | Textos de la interfaz en todos los idiomas soportados (`midterm-i18n`) |
| `draw.rs` | Construye cada frame: paneles, bloques, pestañas, buscador y paleta |
| `peek.rs` | Vista previa de ficheros: encuentra la ruta bajo el ratón, lee su contenido en otro hilo y dibuja la tarjeta |
| `quicklook.rs` | Miniaturas de Quick Look e iconos del Finder (QuickLook, CoreGraphics y LaunchServices, sin dependencias nuevas) |
| `history.rs` | Menú de historial de `↑`: lee lo escrito tras `133;B`, junta historial y sesión, y lo dibuja |
| `prefs.rs` | Panel de Preferencias y guardado de cada opción en `config.toml` |
| `themes.rs` | Temas incluidos y apariencia del sistema |
| `app.rs` | Ventana, teclado, ratón, pestañas, paneles y acciones |
| `app/windows.rs` | Varias ventanas en el mismo proceso: la del evento en curso usa los campos de `App` y las demás guardan los suyos aparte |
| `app/native/` | Lo que la ventana hace distinto en cada sistema: cómo se crea, ampliar, la barra de título |
| `menu.rs` | Barra de menús en macOS (`menu/macos.rs`) y atajos compartidos en Linux y Windows (`menu/desktop.rs`) |
| `os/` | Preguntas al sistema sin `unsafe`: idioma, «reducir movimiento», tiempo sin usar el equipo, modificadores y cómo se escriben los atajos |
| `app/tabdrag.rs` | Arrastrar pestañas: reordenar, llevar a otra ventana, sacar a una nueva o soltar como columna |
| `smart.rs` | Paneles inteligentes (agentes, puertos y procesos): filas, botones, teclado, avisos en la ventana y botones de la barra |
| `smart/procview.rs` | Vista del panel de procesos: columnas, orden, filtro y parar |
| `app/smartglue.rs` | Los paneles inteligentes dentro de la App: como hojas del árbol de paneles, sus datos de todas las ventanas y los avisos |
| `agentstatus.rs` | Estado de cada agente (OSC 7501 o, si no lo cuenta, por su salida) |
| `ports.rs` | Puertos en escucha con `ffi::proc` (sin `lsof`), su proceso y carpeta, y si hablan HTTP (título y framework) |
| `web.rs` | El navegador (`web/macos.rs`): `WKWebView` cargado con `dlopen` y creado al usarlo, con clases de Objective‑C hechas en tiempo de ejecución (atajos, foco y avisos de navegación). En Linux y Windows se abre el navegador externo (`web/desktop.rs`) |
| `web/picker.js` | El selector de elementos de la página, en un mundo aislado y solo con eventos del usuario |
| `webpane.rs` | El panel del navegador: la barra (atrás, adelante, recargar, la dirección editable) y el aviso cuando no carga |
| `app/webglue.rs` | El navegador dentro de la App: la página encima de cada panel tras cada frame, el foco, y los servidores de los terminales que se abren solos |
| `procs.rs` | Tus procesos con `ffi::proc` (libproc en macOS, `/proc` en Linux, Win32 en Windows): CPU por diferencia entre lecturas, memoria, arranque, puertos, y la CPU y memoria de la máquina |
| `aside.rs` | Preguntas al disco desde el hilo de la interfaz, con un plazo |
| `asking.rs` | Si en pantalla parece haber una pregunta, para los agentes que no comunican su estado |
| `rescue.rs` | Copias de lo editado que no se ha podido guardar (`recovered/`) |
| `redact.rs` | Modo directo: encuentra los secretos de una línea, de un fichero o de la rejilla visible (juntando las filas partidas), sin expresiones regulares |
| `keycast.rs` | Modo directo: el visor de las teclas pulsadas, con su fundido |
| `app/procglue.rs` | El panel de procesos dentro de la App: lecturas mientras se ve, filas con la pestaña que los lanzó y pararlos |
| `notify.rs` | Avisos: del Centro de notificaciones en macOS (UserNotifications por el runtime de Objective‑C, sin dependencias), `notify-send` en Linux, avisos de Windows desde WSL y notificaciones nativas de Windows |

El truco de los bloques: al recibir `133;A`, midterm abre un hipervínculo OSC 8 interno (`midterm:<id>`), que se cierra al ejecutar el comando. Así las celdas del prompt llevan la marca, que se mueve con el texto al hacer scroll, al redimensionar (reflow) y al salir del historial. No hay que llevar la cuenta de números de línea.

Para medir la memoria propia: `cargo run --profile production --features memstats`.

## Licencias de las dependencias

`bun scripts/licenses.js --check` compara los paquetes de Cargo de los cinco destinos con el inventario que se incluye en `midterm --licenses`. Tras cambiar dependencias, usa `bun scripts/licenses.js` con `cargo-about` (probado con 0.9.3), revisa las atribuciones y guarda el fichero generado `assets/THIRD-PARTY-NOTICES.txt` junto a `Cargo.lock`. Para compilar la aplicación basta con los archivos del repositorio.

## Publicar una versión

Antes de abrir el repositorio al público, revisa el historial y los archivos de las versiones anteriores, y deja GitHub preparado (*Settings*):

- **Environments → release**: limita *Deployment branches and tags* a `v*`, exige un revisor e impide que los administradores se lo salten. Guarda ahí `PACKAGES_SIGNING_KEY` y los tres secretos de R2, y borra los del repositorio.
- **Rules → Rulesets**: en `main`, sin borrar ni forzar y con las comprobaciones obligatorias. En las etiquetas `v*`, sin mover ni borrar.
- **Actions → General**: permisos de solo lectura y aprobación de los flujos de colaboradores externos.
- **Advanced Security**: avisos privados de vulnerabilidades, Dependabot, *secret scanning* y *push protection*.
- **General → Releases**: versiones inmutables.

Parte de estas opciones solo aparecen al hacerlo público si la cuenta es gratuita: actívalas justo después. Comprueba también los enlaces de descarga desde una sesión sin autenticar. Los instaladores de una etiqueta ya publicada siguen conteniendo el código de aquella etiqueta. Para distribuir cambios de `main` elige un número de versión nuevo.

**Los paquetes de Linux se distribuyen en un dominio público.** Publicar una versión estable de GitHub activa la distribución en `pkg.midudev.com` incluso si el repositorio sigue siendo privado. Usa `--draft` para revisar los archivos en GitHub sin actualizar los repositorios de Linux.

Desde un Mac con Apple Silicon, macOS 27 y Xcode, usa la rama `main` al día y sin cambios pendientes. El primer comando prepara la versión actual y **envía el paquete a Apple**. El segundo ensaya la publicación con repositorios Git temporales. Solo el tercero publica en GitHub.

```sh
./scripts/release.sh --dry-run
./scripts/test-release.sh
./scripts/release.sh X.Y.Z
```

### Firma y notarización

La distribución requiere un certificado **Developer ID Application** con su clave privada en el llavero y un perfil de `notarytool` del mismo equipo. Por defecto se usan el equipo de MIDUDEV S.L. y el perfil `midulive`. Para otro equipo o perfil, define `MIDTERM_TEAM_ID` y `MIDTERM_NOTARY_PROFILE`. Puedes guardar las credenciales de App Store Connect una vez con `xcrun notarytool store-credentials NOMBRE --key AuthKey_ID.p8 --key-id ID --issuer ISSUER`. El certificado y las claves se quedan en el Mac.

`--dry-run` compila con el perfil `production` y `Cargo.lock` bloqueado, firma con *hardened runtime*, sello de tiempo y [los permisos de Midterm](../assets/entitlements.plist), y **envía la app a Apple**. Tras la aceptación, adjunta el comprobante y verifica la firma y Gatekeeper. Deja en `target/dist/` la app, `Midterm-X.Y.Z-macos-arm64.zip`, su `.sha256`, las notas y el cask `midterm.rb`. Para probar el empaquetado sin notarización, usa `NO_NOTARIZE=1 ./scripts/package-macos.sh`. La publicación siempre recompila y exige la notarización.

Las compilaciones locales de `bundle.sh`, `install.sh` y el vigilante prefieren el mismo Developer ID para conservar los permisos. Admiten `MIDTERM_SIGN_IDENTITY` y, si falta el certificado, usan otra identidad disponible o firma ad hoc. Solo `--dev` omite el sello de tiempo para evitar la petición a Apple en cada guardado. El vigilante trabaja en `target/Midterm.app` y espera a que cierres Midterm para instalar el cambio.

El [script de firma](../scripts/macos-sign.sh) es independiente de Cargo y del resto del repositorio. Para reutilizarlo en otro proyecto, copia ese archivo y ejecuta `./scripts/macos-sign.sh --help`. La orden `doctor` comprueba el llavero, `sign` firma una copia, `package` además la envía a Apple y genera el ZIP, y `verify` comprueba la app notarizada. Usa el plist de permisos propio de la app. Para una app con componentes internos ya firmada por su exportador, usa `notarize` para conservar las firmas.

### GitHub, Linux, Windows y Homebrew

Necesitas GnuPG con `gpg` y `gpgv`. La publicación ejecuta `cargo test --locked --workspace --no-fail-fast` antes de crear la etiqueta. En cada solicitud de cambios, Linux ejecuta la suite, las pruebas de Bash y las de instalación en x86_64 y ARM64. Los paquetes portátiles se prueban una vez montados. Los paquetes solo se adjuntan a borradores.

Los flujos recompilan solo lo que ha cambiado: `main` guarda en la caché de Actions lo compilado, con los datos incrementales de `rustc`, y [`cargo-target`](../.github/actions/cargo-target/action.yml) lo recupera. Los paquetes que se distribuyen no usan esa caché, sino [lo que compiló el mismo flujo, Packages, en `main`](../.github/actions/release-build/action.yml), que se guarda 90 días. Para que una release tarde lo mínimo, sube antes `main` y espera a que acabe Packages: solo faltará compilar la versión. Si no, también se compila lo que haya cambiado, alrededor de un minuto más. Si sospechas de lo guardado, por ejemplo tras revertir una dependencia maliciosa, bórralo antes de la siguiente release y se compilará todo de nuevo:

```sh
gh cache delete --all
gh api --paginate "repos/{owner}/{repo}/actions/artifacts?per_page=100" --jq '.artifacts[] | select(.name | startswith("release-build-")).id' |
  xargs -I ID gh api -X DELETE "repos/{owner}/{repo}/actions/artifacts/ID"
```

Con una copia de los archivos de una versión firmada puedes verificar las dos arquitecturas de Linux y Windows sin red y sin importar claves a tu llavero. La prueba de preparación requiere que la versión de `Cargo.toml` coincida con la descarga. En macOS comprueba también el ZIP notarizado. En Linux prueba el AppImage y el contenido del tar de su arquitectura en una carpeta temporal.

```sh
./scripts/verify-packages.sh X.Y.Z /ruta/a/la/descarga
MIDTERM_TEST_PACKAGES=/ruta/a/la/descarga cargo test --locked stages_real_release_packages -- --ignored
```

Inicia sesión con `gh auth login` con acceso de escritura a Midterm y al tap. `release.sh X.Y.Z` actualiza la versión en `Cargo.toml` y el plist, crea el commit `chore(release): vX.Y.Z` y lo sube a una rama temporal, `release/vX.Y.Z`. GitHub compila y prueba ahí los paquetes de Linux y Windows mientras el Mac pasa las pruebas, compila, firma y notariza. Cuando todo ha salido bien, sube a la vez el commit a `main` y la etiqueta, borra la rama y adjunta el ZIP y su suma al borrador. Si algo falla antes, revierte el commit, borra la rama y el número de versión queda libre. Si una máquina de Actions deja de responder, corta la ejecución a los seis minutos y repite lo que faltaba.

En la rama corren las pruebas de [macOS y web](../.github/workflows/checks.yml), [Linux](../.github/workflows/linux-checks.yml) y [Windows](../.github/workflows/windows-checks.yml), y [Packages](../.github/workflows/packages.yml), que también corre en cada cambio de `main` y que compila, empaqueta y prueba lo que se distribuye, incluida la instalación y desinstalación del MSI. La etiqueta lanza [Release](../.github/workflows/release.yml), que no compila nada: comprueba que los cuatro flujos han pasado en ese mismo commit, firma los paquetes y los adjunta al borrador.

Antes de publicar se comprueban los paquetes Linux, los EXE y MSI de Windows de ambas arquitecturas y las sumas firmadas. El script vuelve a descargar el ZIP de macOS y verifica SHA-256, firma, equipo, identificador, versión, arquitectura y notarización. La publicación de una versión estable activa [Linux repositories](../.github/workflows/linux-repo.yml). Para repositorios públicos actualiza `Casks/midterm.rb` en `midudev/homebrew-tap` con la suma del ZIP descargado. Si el repositorio sigue privado, el cask queda en local hasta que Homebrew pueda descargarlo. Una versión con sufijo o un borrador marcado como preliminar se publica sin cambiar la última versión estable ni el cask.

- `./scripts/release.sh --draft X.Y.Z` deja el borrador completo para revisarlo.
- `./scripts/release.sh --publish X.Y.Z` retoma el borrador y comprueba los paquetes antes de publicar, aunque `main` haya avanzado. Si falló Release, vuelve a lanzarlo desde Actions.
- Con `--macos-only` al final, los dos siguen adelante sin Linux ni Windows y comprueban solo macOS y web.
- `./scripts/release.sh --tap X.Y.Z` actualiza únicamente Homebrew desde una versión pública, por ejemplo tras abrir el repositorio o si falló la actualización del tap.

El cliente móvil y su servidor se [despliegan por separado](../remote/README.md). Si hay cambios en `remote/`, ejecuta `bun install --frozen-lockfile`, `bun test` y `cf build` en esa carpeta. Tras desplegar el Worker, comprueba la vinculación por QR, el envío de texto y la desvinculación desde el teléfono.
