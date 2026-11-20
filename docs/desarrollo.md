# Desarrollo

## Compilar e instalar

Necesitas Rust (`curl https://sh.rustup.rs -sSf | sh`) y las Command Line Tools de Xcode (`xcode-select --install`).

```sh
./scripts/bundle.sh                 # compila y crea target/Midterm.app
cp -R target/Midterm.app /Applications/
```

O directamente `./scripts/install.sh`, que compila e instala (o actualiza) `/Applications/Midterm.app`.

## Mientras desarrollas

Para probarla sin instalar durante el desarrollo, usa `cargo run --profile dev-fast`. Este perfil conserva optimizaciones y reutiliza la compilación anterior al editar código. Para probar la versión de distribución, usa `cargo run --release`.

Los tests van en debug: `cargo test` recompila en menos de 1 s tras un cambio y los ~190 tests tardan 0,1 s. Con `--release` cada cambio cuesta ~20 s (LTO completa y una sola unidad de código, para el binario de distribución), así que `cargo build --release` y `cargo test --release` quedan para medir rendimiento o tamaño; para comprobar que compila, `cargo check` o `cargo build`.

**Mientras desarrollas**, `./scripts/watch.sh start` deja un LaunchAgent que reinstala la app con `dev-fast` cada vez que cambia el código, los recursos o la configuración de compilación (también tras reiniciar el Mac). Avisa con una notificación cuando termina o si falla la compilación. Si Midterm está abierta no se cierra: la versión nueva se usa al reabrirla. `./scripts/watch.sh stop` lo desactiva, `status` dice si está activo y `log` muestra la salida. Sin argumentos vigila en primer plano.

Para medir rendimiento y memoria, el banco de pruebas: [`scripts/bench/README.md`](../scripts/bench/README.md).

## Cómo está hecho

| Fichero | Qué hace |
|---|---|
| `pane.rs` | PTY y shell (hilos de lectura y escritura bloqueantes), estado del terminal |
| `agents.rs` | Qué agente corre en un panel: el grupo de procesos en primer plano del PTY y el ejecutable y los argumentos de cada proceso (`KERN_PROCARGS2`) |
| `logos.rs` | Logos de los agentes: trazados SVG, relleno con antialiasing, degradados y desenfoque gaussiano |
| `scanner.rs` | Intercepta OSC 133 y marca el prompt dentro de la propia rejilla; recoge el estado de Claude Code (OSC 7501) y el progreso (OSC 9;4); reconoce XTVERSION para contestarla |
| `blocks.rs` | Reconstruye los bloques a partir de esas marcas y detecta enlaces |
| `renderer.rs` | Metal: rectángulos y glifos instanciados en capas sobre un `CAMetalLayer`, atlas que crece bajo demanda |
| `font.rs` | Fuentes con CoreText (vía `crossfont`) y reserva automática para emoji y CJK |
| `boxdraw.rs` | Caracteres de caja y bloque dibujados a mano |
| `diff.rs` | Pide los cambios a `git` en paralelo, parsea el diff y calcula las palabras que cambian |
| `diffview.rs` | Panel de cambios: filas virtualizadas, cabecera fija, contexto desplegable, teclado y ratón |
| `syntax.rs` | Resaltado de sintaxis mínimo por líneas (el estado entre líneas cabe en un byte) |
| `draw.rs` | Construye cada frame: paneles, bloques, pestañas, buscador y paleta |
| `peek.rs` | Vista previa de ficheros: encuentra la ruta bajo el ratón, lee su contenido en otro hilo y dibuja la tarjeta |
| `quicklook.rs` | Miniaturas de Quick Look e iconos del Finder (QuickLook, CoreGraphics y LaunchServices, sin dependencias nuevas) |
| `history.rs` | Menú de historial de `↑`: lee lo escrito tras `133;B`, junta historial y sesión, y lo dibuja |
| `prefs.rs` | Panel de Preferencias y guardado de cada opción en `config.toml` |
| `themes.rs` | Temas incluidos y apariencia del sistema |
| `app.rs` | Ventana, teclado, ratón, pestañas, paneles y acciones |
| `app/windows.rs` | Varias ventanas en el mismo proceso: la del evento en curso usa los campos de `App` y las demás guardan los suyos aparte |
| `app/tabdrag.rs` | Arrastrar pestañas: reordenar, llevar a otra ventana, sacar a una nueva o soltar como columna |
| `smart.rs` | Paneles inteligentes (agentes, puertos y procesos): filas, botones, teclado, avisos en la ventana y botones de la barra |
| `smart/procview.rs` | Vista del panel de procesos: columnas, orden, filtro y parar |
| `app/smartglue.rs` | Los paneles inteligentes dentro de la App: como hojas del árbol de paneles, sus datos de todas las ventanas y los avisos |
| `agentstatus.rs` | Estado de cada agente (OSC 7501 o, si no lo cuenta, por su salida) |
| `ports.rs` | Puertos en escucha con libproc (sin `lsof`), su proceso y carpeta, y si hablan HTTP (título y framework) |
| `web.rs` | El navegador: `WKWebView` cargado con `dlopen` y creado al usarlo, con clases de Objective‑C hechas en tiempo de ejecución (atajos, foco y avisos de navegación) |
| `webpane.rs` | El panel del navegador: la barra (atrás, adelante, recargar, la dirección editable) y el aviso cuando no carga |
| `app/webglue.rs` | El navegador dentro de la App: la página encima de cada panel tras cada frame, el foco, y los servidores de los terminales que se abren solos |
| `procs.rs` | Tus procesos con libproc: CPU por diferencia entre lecturas, memoria, arranque, puertos, y la CPU y memoria de la máquina |
| `redact.rs` | Modo directo: encuentra los secretos de una línea, de un fichero o de la rejilla visible (juntando las filas partidas), sin expresiones regulares |
| `keycast.rs` | Modo directo: el visor de las teclas pulsadas, con su fundido |
| `app/procglue.rs` | El panel de procesos dentro de la App: lecturas mientras se ve, filas con la pestaña que los lanzó y pararlos |
| `notify.rs` | Avisos del Centro de notificaciones (UserNotifications por el runtime de Objective‑C, sin dependencias) |

El truco de los bloques: al recibir `133;A`, midterm abre un hipervínculo OSC 8 interno (`midterm:<id>`), que se cierra al ejecutar el comando. Así las celdas del prompt llevan la marca, que se mueve con el texto al hacer scroll, al redimensionar (reflow) y al salir del historial. No hay que llevar la cuenta de números de línea.

Para medir la memoria propia: `cargo run --release --features memstats`.
