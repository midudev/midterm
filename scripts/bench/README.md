# Banco de pruebas de memoria y rendimiento

Lanza midterm aislado (su propio `HOME`, sin tu configuración ni tu historial), con una shell de
pruebas que hace lo que diga cada escenario, y mide desde fuera. Nada toca la app instalada.

```sh
cargo build --profile production --features bench --target-dir target/bench   # binario con los ganchos
export BENCH_DIR=/ruta/de/trabajo                                   # por defecto, $TMPDIR/midterm-bench
BIN=target/bench/production/midterm

scripts/bench/mem.sh $BIN antes                 # todos los escenarios → $BENCH_DIR/out/antes.tsv
scripts/bench/mem.sh $BIN despues spinner flood # solo algunos
scripts/bench/tp.sh 8 $BIN_A $BIN_B             # caudal y fps, 8 + 8 intercaladas, Mann-Whitney
scripts/bench/cpu.sh $BIN antes                 # CPU por escenario → $BENCH_DIR/out/cpu-antes.tsv
scripts/bench/check.sh $BIN                     # CPU y Metal pintan lo mismo, píxel a píxel
scripts/bench/pix.sh $BIN_A $BIN_B              # dos binarios pintan lo mismo
```

Para medir la versión distribuida usa `--profile production` (LTO completa). Para probar cambios
en la app con capturas y órdenes por `cmd`, basta con
`cargo build --profile dev-fast --features bench --target-dir target/bench` y
`BIN=target/bench/dev-fast/midterm`.

## Linux

En Linux, compila con `cargo build --profile production --features bench --locked` y ejecuta
`scripts/bench/linux.sh target/production/midterm`. Necesitas Xvfb, xdotool, ImageMagick, Weston
y Perl. La prueba abre pantallas virtuales de X11 y Wayland con un HOME temporal. Compara los
píxeles enviados al compositor con un repintado completo en cada frame y comprueba la imagen
al ocultar y restaurar la ventana en X11.

Añade `--gpu` a `scripts/bench/linux.sh BIN` para comparar una escena de texto y gráficos
entre CPU y Vulkan en ambas pantallas y repetir las interacciones con wgpu. La prueba falla
si se vuelve a la CPU o si el error absoluto medio supera el 1 %. Sin GPU física se puede
usar Lavapipe de Mesa con `VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json`
(la ruta depende de la distribución).

En Ubuntu 24.04, Weston 13 con Pixman a veces se cierra al redimensionar la ventana
durante la prueba por CPU. Para aislarlo, `WESTON_RENDERER=gl` cambia solo el renderizador
del compositor de prueba. Midterm sigue usando el modo indicado por el banco.

Desde macOS, con la máquina de [desarrollo de Linux](../../docs/linux.md), los comandos son

```sh
scripts/linux.sh build --profile production --features bench --locked
scripts/linux.sh run sh -c 'scripts/bench/linux.sh "$HOME/target/production/midterm"'
# OrbStack excluye Lavapipe por defecto. Habilitarlo solo para la prueba.
scripts/linux.sh run sh -c 'unset VK_LOADER_DRIVERS_DISABLE; VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json scripts/bench/linux.sh "$HOME/target/production/midterm" --gpu'
```

Para comparar dos binarios de Linux compilados con esos mismos parámetros, ejecuta
`python3 scripts/bench/linux-cpu.py BIN_ANTES BIN_DESPUÉS` en la máquina Linux. Usa Weston
sin pantalla y el escenario `dense` a 1440 × 900. Llena la terminal de texto y actualiza
un contador cada 20 ms. Alterna cuatro muestras por versión, con un segundo de calentamiento
y cinco de medición. Muestra las medianas de CPU del proceso en ms/s y memoria residente en MiB.
La medición excluye la shell y el compositor. En macOS puedes ejecutar
`scripts/bench/cpu.sh "$BIN" prueba dense`.

## Piezas

| Fichero | Qué hace |
| --- | --- |
| `lib.sh` | `launch`, `cmd`, `measure`, `fps`, `stop`; crea la config aislada y el fichero de 100 MB |
| `shell.sh` | La shell que midterm ejecuta en cada pestaña: un modo por escenario (`BENCH_MODE`) |
| `replay.pl` | Reproducción sintética de una sesión de uso (prompts, diff, agente, compilación, TUI) |
| `mem.sh` | Escenarios de memoria |
| `measure.py` | Footprint y desglose de un proceso: pool de Metal, IOSurface, malloc sucio y vivo, resto |
| `tp.sh`, `stats.py` | Caudal (300 MB) y fps, con mediana y p de Mann-Whitney |
| `cpu.sh` | CPU del proceso por escenario (ms de CPU por segundo) y frames; con `BENCH_SAMPLE=1`, un `sample` de cada uno |
| `check.sh` | Recorre las pantallas con `MIDTERM_RENDER=check` y cuenta píxeles distintos |
| `pix.sh`, `pixdiff.py` | Compara el último frame de dos binarios (o dos entornos) |

`scripts/bench/prompt.sh` prueba la integración real de zsh en un servidor de tmux aislado. Retiene Git mientras edita una línea y comprueba el texto y las coordenadas del cursor antes y después del refresco, tanto en un panel ancho como en uno estrecho. Requiere tmux y se puede ejecutar sin compilar midterm.

## Escenarios de `mem.sh`

| Escenario | Qué mide |
| --- | --- |
| `idle` | Reposo, a los 20 s |
| `busy` | Pestaña trabajando (OSC 9;4;3), a los 20 s |
| `spinner` | `\r` y una línea cada 80 ms, como Claude Code, a los 20 s |
| `flood` | 300 MB a tope: justo después y a los 15 s; caudal y fps |
| `churn` | Llenar y vaciar el scrollback tres veces, a los 15 s |
| `resize` | Scrollback lleno y, después, 20 redimensionados |
| `tabs` | Reposo, 5 pestañas con el scrollback lleno, y tras cerrarlas |
| `windows` | Dos ventanas en reposo |
| `panels` | Los tres paneles inteligentes abiertos, a los 20 s |
| `hidden` | Un spinner en una pestaña que no se ve: cuenta los frames (deben ser 0) |
| `replay` | La reproducción: con el agente trabajando y 15 s después de acabar |

## Escenarios de `cpu.sh`

`idle`, `busy`, `spinner`, `hidden` y `panels` como en `mem.sh`; `tick` (un carácter cada 1,5 s),
`agent` (el tramo del agente de la reproducción) y `split` (lo mismo en dos paneles, uno de ellos
atenuado). El tiempo de CPU total baila mucho con la máquina cargada: para comparar dos binarios,
intercalar varias ejecuciones o mirar el tiempo por frame (`BENCH_ENV='MIDTERM_BENCH_FRAMES=2'` y
las líneas `cpu_frame` de `$O/stderr`).

## Variables

- `BENCH_VISIBLE=1`: la ventana toma el foco (reposo con foco, parpadeo del cursor). Sin ella se
  abre sin quitarle el foco a lo que estés usando (`MIDTERM_BACKGROUND`).
- `BENCH_CONFIG='cursor_blink = true'`: líneas que se añaden a la config aislada.
- `BENCH_ENV='MIDTERM_RENDER=metal'`: entorno extra para midterm.
- `BENCH_MSE=0`: sin `MallocSpaceEfficient` (en la app llega por `LSEnvironment`; aquí, por el entorno).
- `BENCH_SIZE=1512x950`: tamaño de la ventana en puntos (3024×1900 px a 2x).

## Ganchos en la app (solo con `--features bench`)

- `MIDTERM_BENCH_SIZE`: tamaño inicial de la ventana.
- `MIDTERM_BENCH_UNOCCLUDED=1`: pinta aunque la ventana esté tapada del todo (`cpu.sh` lo pone:
  así la medida no depende de lo que haya delante).
- `MIDTERM_BENCH_FRAMES=1`: cada segundo con frames, a stderr: frames, espera en conseguir dónde
  pintar y cuántos fueron por CPU. Con `2`, además una línea por frame de CPU y las notas del
  renderer (`settle`, `park`, `volátil`).
- `$BENCH_OUT/cmd`: órdenes para la ventana (`tab`, `closetab`, `window`, `palette`, `resize N`,
  `shot RUTA` (vuelca a un PPM la ventana tal como la compone el sistema: lo que se ve),
  `tabdrag I X Y` (agarra la pestaña I por el centro y la lleva a X, Y en puntos), `tabcancel`,
  `focus 1|0` (la ventana gana o pierde el foco sin quitárselo a la app que uses),
  `notices` (tres avisos de agentes de muestra, ya entrados y sin caducar), `mouse X Y` (pone el
  ratón en X, Y en puntos),
  `do split|prefs|agents|ports|procs|changes|find|theme|zoomin|selectall`); al acabar aparece
  `$BENCH_OUT/cmd-done`.

En macOS puedes usar `MIDTERM_RENDER=cpu|metal` (todo por CPU o todo por Metal) y
`MIDTERM_RENDER=check` (pinta cada frame de las dos formas, sin enseñarlo, y escribe cuántos
píxeles no coinciden). En macOS y Linux funciona `MIDTERM_RENDER=verify` (todo por CPU y, tras cada frame, compara lo
repintado por baldosas con el frame pintado entero: `verify: 0 distintos`).

## Cómo medir sin engañarse

- `vmmap` y `footprint` paran el proceso uno o dos segundos: no midas dos cosas seguidas que
  dependan del tiempo.
- Para comparar lo que se ve en pantalla usa la orden `shot`: la app captura su propia ventana
  y no necesita permiso de grabación de pantalla.
- `screencapture -l` sobre la ventana hace aparecer el pool de Metal (~196 MB) en el proceso
  capturado durante unos segundos: no captures antes de medir memoria.
- Bloques del pool: `vmmap <pid> | grep '^owned unmapped (graphics)' | grep -c 8192K`.
- Quién reserva: `MallocStackLogging=full MallocStackLoggingDirectory=<dir>`; `malloc_history
  -allEvents` saca GB: procésalo en streaming.
- El caudal varía un 10 % entre ejecuciones y más con la máquina cargada: siempre intercalado
  (`tp.sh`), con N ≥ 8, y mirando la p.
- Las ventanas tapadas del todo no se pintan; en segundo plano el cursor no parpadea.
