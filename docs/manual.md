# Manual de midterm

Funciones, atajos y opciones. Para empezar, el [README](../README.md).

## Lo que hace

### Comandos e historial

**Bloques de comandos** (zsh): cada comando y su salida forman un bloque.

- Una línea fina los separa; los que fallan llevan barra y fondo rojos.
- Al pasar el ratón: duración y código de salida (`✓ 1.2 s`, `✗ 1 · 0.3 s`).
- `⌘↑`/`⌘↓` los recorren, `⌘C` copia la salida del seleccionado y `⌘⇧C` su comando. Clic en el margen izquierdo lo selecciona.

#### Personalizar el prompt

**Prompt propio** (zsh): una fila de chips y el cursor debajo, sin depender de tu configuración. Carpeta y cursor salen al instante; git va en segundo plano (mientras, los últimos datos de esa carpeta). En un repo, la rama (o el commit en *detached HEAD*) y los cambios: `± 0` si está limpio, o ficheros y líneas añadidas y borradas (`± 3 +12 -4`).

Un chip nunca se parte: pasa entero a la fila siguiente o, si no cabe ni solo, no sale (también al redimensionar); los que piden otra fila esperan al siguiente prompt para no mover el texto. Los dibuja midterm (sin Nerd Font). En paneles nuevos el cursor sale ya bajo el hueco de los chips, que entran con un fundido.

Para el tuyo (starship, p10k…): `prompt = "shell"`.

#### Editar un comando

**Edición tipo Warp**: un clic en el comando que escribes lleva el cursor ahí; `⌥←/→` por palabras (`⌥⌫` borra una; también en los agentes a pantalla completa), `⌘←/→` inicio y fin, `⌘⌫` borra la línea y `⇧↩` añade una línea sin ejecutar (también en Claude Code). El comando se pone verde si existe (programa, alias, función o builtin); con zsh-syntax-highlighting manda el suyo.

#### Buscar en el historial

**Historial con `↑`** (como Warp): en el prompt, `↑` abre un menú con tus últimos comandos y cuándo se ejecutaron (el más reciente abajo), filtrado por lo escrito (`git`+`↑`: solo los de git) y mientras escribes. `↑↓` elige, `↩` ejecuta, `⇥` o clic lo deja para editar y `Esc` (o `↓` desde el último) cierra.

Junta el historial de tu shell (zsh, bash o fish) con lo de esta sesión aunque no se haya guardado y omite los que empiezan por espacio. En comandos de varias líneas, `↑` sube de línea. `history_menu = false` lo desactiva.

#### Completar comandos y rutas

**Sugerencias** (zsh, como fish): tras el cursor, tenue, el comando más reciente del historial que empieza por lo escrito; `⇥`, `→` o `⌘→` lo aceptan y `⌥→`, palabra a palabra.

Sin historial, completa una ruta que solo puede ser una (`ls ~/Dev/mid` → `term/`).

Tras `cd`/`pushd`, la primera carpeta existente que encaje (`cd sr` → `c/`, o en medio del nombre: `cd rust` → `aprenderust.dev/`, también en `$cdpath`; con `cd ` o `cd src/`, solo si hay una), saltando las del historial que aquí no existen.

`⇥` solo acepta con la sugerencia visible y justo tras completar no sugiere, para que el segundo `⇥` abra el menú. Lo calcula zsh sin lanzar procesos y solo al cambiar lo escrito. Con zsh-autosuggestions se usan las suyas, pintadas igual. `autosuggest = false` lo desactiva.

#### Abrir la paleta de comandos

**Paleta** (`⌘P`). Busca acciones y comandos del historial de zsh o bash. En Windows, usa `Ctrl+Mayús+P` para buscar en el historial de PowerShell o Git Bash según la shell activa. El comando elegido queda escrito sin ejecutarse.

### Espacios y paneles

Para **reordenar los espacios**, arrastra una pestaña de la barra superior hacia la izquierda o la derecha. Las demás se apartan para mostrar dónde quedará. Suéltala para colocarla o pulsa `Esc` para cancelar.

**Tarjetas flotantes autoajustables**: al entrar, la pantalla inicial ocupa toda la ventana, sin barra de pestañas. Cada terminal que abres (un agente, `⌘D`, `⇧⌘T` o `+`) es una tarjeta (esquinas redondeadas y cabecera) que se reparte el espacio sola; si no caben, las más estrechas se pliegan en píldoras verticales.

#### Reorganizar los paneles

Arrastrar su cabecera (o `⌘`+arrastrar desde cualquier punto) la recoloca en el mosaico: sobre otra tarjeta va al lado más cercano al ratón (en su centro, se cambian de sitio); en el borde de la zona de paneles, ocupa una columna (o fila) entera. Se marca el hueco que ocupará y, al soltarla, todas se deslizan a su sitio; fuera de un destino no cambia nada.

Su botón de flotar (o `⌥⌘F`) la despega encima de las demás, doble clic en la cabecera la amplía y cerrar la última (`⌘W` o `×`) vuelve a la pantalla inicial.

#### Cambiar el tamaño de un panel

**Paneles redimensionables**: arrastra el hueco entre dos paneles o usa `⌃⌘`+flechas. Doble clic en el hueco lo reparte a partes iguales; `⌃⌘0` iguala todos.

Mínimo 12 columnas × 3 filas: si sigues estrechando, la columna se pliega en una pestaña vertical con lo que ejecuta y su actividad, sin mover las demás. Un clic en ella, `⌘⌥`+flechas o tirar de su borde la abre a un tamaño legible. Plegada, el programa conserva su tamaño y su salida no se reordena.

**Ampliar un panel** (`⇧⌘↩` o su botón): llena la pestaña y los demás quedan a los lados como tiras con su nombre, el logo del agente y su actividad (gira mientras trabaja; punto verde o rojo al terminar). Clic en una tira o `⌘⌥`+flechas amplía esa. `⇧⌘↩`, restaurar, dividir o igualar devuelve la pestaña como estaba, con sus tamaños. Se recuerda al cerrar.

#### Poner un panel sobre los demás

**Paneles flotantes** (`⌥⌘F` o los controles de la esquina superior derecha, con dos o más paneles): cualquier panel (terminal, navegador, puertos…) flota dentro de la ventana a ~65 % × 78 %, con cabecera.

Se arrastra por la cabecera (o con `⌘` desde cualquier punto) y se imanta a los bordes; sus bordes y esquinas cambian el tamaño. Se ancla a la esquina más cercana, así sigue en su sitio al redimensionar la ventana.

Sus botones lo pliegan en una píldora con su estado (un clic la abre), lo devuelven al mosaico (junto al panel de debajo; también `⌥⌘F`) o lo cierran. Un clic lo sube encima.

Llevado al borde de la zona se marca la columna (o fila) que ocupará y, al soltarlo, vuelve al mosaico; en otro sitio sigue flotando. Se recuerdan al cerrar.

#### Nombres, plantillas y varios terminales a la vez

- **Menú del botón derecho**: en un terminal, copiar, pegar, dividir, limpiar o **exportar su salida** a un fichero. En una pestaña, **renombrar**, duplicar, cerrar las demás o guardarla como plantilla.
- **Plantillas**: «Guardar espacio como plantilla» recuerda la carpeta de cada terminal y cómo está dividido el espacio. Se abren desde la paleta y se guardan en `layouts.toml`, junto a `config.toml`.
- **Escritura sincronizada** (`⌥⇧⌘B`): lo que escribes o pegas va a todos los terminales del espacio. Con el mismo atajo se apaga.
- **Worktrees de Git**: «Nuevo git worktree» en la paleta pide el nombre de la rama, la crea si no existe y la abre en un espacio nuevo. Los que ya tienes también salen en la paleta.
- **SSH**: la paleta ofrece los servidores de `~/.ssh/config`.

#### Confirmar antes de cerrar

Con `confirm_close = "running"`, Midterm pregunta antes de cerrar un panel, una pestaña o la aplicación si hay algo en marcha; con `"always"`, siempre. Por defecto no pregunta (`"never"`): lo cerrado se recupera con `⌘Z`.

#### Desplegar Midterm con un atajo (macOS)

Con `quake_mode = true`, `⌃\`` muestra u oculta Midterm desde cualquier aplicación, pegado arriba de la pantalla. `quake_hotkey` cambia el atajo y `quake_height`, la altura.

#### Desactivar las animaciones

**Transiciones**: al dividir, cerrar, ampliar, plegar o mover paneles, cada uno se desliza a su sitio (~200 ms).

Con «Reducir movimiento» (Ajustes del Sistema → Accesibilidad) no se anima. `animations = false` (Preferencias → Animaciones) las quita todas: transiciones, fundidos, hover, títulos que se deslizan y el zoom de macOS al abrir y cerrar ventanas; el cursor parpadea sin fundido. Los indicadores de actividad siguen girando: no adornan, dicen que algo trabaja.

#### Recuperar la sesión anterior

**La sesión vuelve al abrir**: al salir (`⌘Q`, Dock, apagar o cerrar sesión) se guardan ventanas (sitio y tamaño), pestañas, divisiones, paneles inteligentes y lo que mostraba cada terminal (colores y bloques). Al abrir vuelve igual, cada terminal en su carpeta con lo anterior sobre el prompt y una línea tenue «Sesión recuperada · fecha».

Lo que corría no sigue, pero las conversaciones de Claude Code, Codex y Antigravity se reanudan (`claude --resume`, `codex resume` y `agy --resume` con su id). La de Codex, solo si no hay duda de cuál es: la comunica él mismo (`OSC 7577`) o, si no lo hace (por ejemplo, con acceso total al disco), es la única de esa carpeta con el nombre que muestra el título. Si aún no tiene nombre o has cambiado los elementos del título en la configuración de Codex, puede que no se reanude. Gemini CLI, opencode, Copilot, Qwen Code, Goose y Kimi no dan su id: se reabre la última conversación del agente, y solo si ese agente no está en otro panel, para no abrir la misma dos veces. Cerrar la última ventana la descarta (solo se recuerda dónde estaba).

**Salir en macOS lo cierra todo** (también al cerrar la última ventana), incluso lo que separaste del terminal: servidores de `tmux` y `screen`, procesos con `nohup` o `setsid` y demonios de los agentes. Reciben SIGTERM y, a los 3 segundos, SIGKILL los que sigan. Es a propósito: mientras quede alguno, el Dock enseña la app «Ejecutándose en segundo plano». Para que algo siga al salir, no lo arranques desde Midterm (por ejemplo, usa `launchd`) o déjalo en otra máquina. Cerrar una pestaña, un panel o una ventana, si queda otra, no los toca. En Linux, lo que separas del terminal sigue al salir.

Se guarda en `session/`, dentro de la carpeta de datos de cada sistema (ver Configuración). Solo la primera instancia de Midterm recupera y guarda la sesión. Puedes desactivar la restauración con `restore_session = false`.

Si Midterm no puede leer la sesión o la guardó una versión incompatible, te avisa y conserva la carpeta sin sobrescribirla. Para empezar de cero, cierra Midterm y mueve `session/` a un lugar privado. La copia puede contener texto sensible del terminal. Si dos arranques seguidos se cierran de golpe nada más recuperarla, el siguiente la aparta como `session.failed-<fecha>` en la misma carpeta, te avisa y empieza de cero.

### Git y ficheros

**Cambios (git diff)** (`⌘E` o clic en el chip de la rama o de los cambios): panel a la derecha con los cambios sin confirmar del repo del panel activo, incluidos los ficheros sin seguimiento.

Cada fichero va en su tarjeta con `+añadidas −quitadas`, sintaxis resaltada y las palabras cambiadas dentro de cada línea. El contexto oculto se despliega con un clic; lockfiles y diffs enormes empiezan plegados.

Se recarga al terminar cada comando y al volver a la ventana, y sigue al terminal activo. Arrastrando su borde a la derecha se pliega en una pestaña vertical con el resumen; un clic (o `⌘E`) lo abre.

#### Recorrer un diff con el teclado

- `↑↓`/`j k` desplazan; `n`/`p`, cambio siguiente/anterior; `]`/`[` (o `⇥`), fichero siguiente/anterior.
- `↩` pliega el fichero, `a` pliega o despliega todos y `e` despliega su contexto.
- `s` acepta (*stage*) el fragmento marcado en el margen: el que tiene debajo el ratón o, si te mueves con el teclado, el primero que se ve. `X` lo descarta: la primera vez lo marca en rojo y la segunda lo confirma, porque no se puede deshacer. Un fichero sin seguimiento va a la papelera.
- `f` lo amplía a toda la ventana (con la lista de ficheros) o lo acopla; su borde cambia el ancho.
- `y` copia la ruta, `r` recarga y `Esc` cierra; `⌘⌥←/→` mueven el foco entre terminal y panel.
- `midterm --diff` abre con el panel ya abierto.

#### Commit, push y stash

- `C` o **Commit** pide el mensaje y confirma lo preparado; si no hay nada preparado, todos los cambios. Si el commit falla (por un hook, por ejemplo), el diálogo vuelve con tu mensaje.
- `S` prepara todo, `U` quita el fichero de lo preparado, `P` o **Push** sube la rama y `Z` guarda los cambios en el stash. Push y stash preguntan antes.
- `v` cambia entre la vista unificada y la de lado a lado.

Estas órdenes son como escribirlas tú en el terminal: usan tus hooks, tu firma y tus credenciales. Van en segundo plano, de una en una.

Solo dibuja lo visible (200 000 líneas cuestan como 20) y pide los cambios a `git` en otro hilo (~15 ms en un repo normal). Sin librerías: `git` y un resaltador propio de ~1000 líneas.

Al consultar un repositorio, Midterm no ejecuta los hooks, filtros ni programas que defina su configuración. Por eso no cuenta los cambios sin confirmar dentro de los submódulos, y los ficheros que pasan por un filtro propio del repositorio se preparan o descartan desde el terminal. Git LFS instalado para tu usuario funciona igual que siempre.

#### Explorar los ficheros del proyecto

**Ficheros** (`⇧⌘E` o el botón «Ficheros» al pie de la barra lateral): el árbol de la carpeta del panel activo en la barra lateral, desde la raíz de su repositorio (o, fuera de uno, desde la carpeta del terminal; en la pantalla de inicio, la elegida en ella). Sigue al panel al cambiar de pestaña o de carpeta y recuerda lo desplegado de cada proyecto.

Cada fichero lleva el logo de su tecnología y lo que dice git, como en el panel de cambios: el nombre en el color de su cambio con la letra a la derecha (`M`, `A`, `U`, `R`), un punto en las carpetas con cambios dentro y lo ignorado (y `.git`) atenuado; arriba, la carpeta y la rama.

Se relee cada 3 s mientras se ve (cada 12 s con la ventana detrás), al terminar un comando o un turno de un agente y al volver a la ventana: así se ve lo que va tocando el agente.

- Clic en una carpeta la despliega o la pliega; en un fichero, lo abre en el visor de midterm (el código y el texto; lo demás, con su app). `⌘`+clic: en el Finder.
- Arrastrar un fichero o una carpeta a un terminal escribe su ruta (en la pantalla de inicio, lo adjunta), como al soltarlo desde el Finder.
- Con el foco en la barra: `↑↓`/`j k` eligen, `→`/`l` despliega (o entra), `←`/`h` pliega (o sube a la carpeta de arriba), `↩` abre y `Esc` vuelve a los agentes. El botón de arriba pliega todas las carpetas.
- El botón derecho abre el menú del fichero o la carpeta: abrir, mostrar en el Finder, copiar la ruta, crear un fichero o una carpeta, renombrar o mover a la papelera.
- El buscador (`/` o `⇧⌘F`) busca por nombre en todo el proyecto (los ficheros que git sigue o no ignora; fuera de un repo, sin carpetas ocultas ni de dependencias) y `↩` abre el primero.

#### Buscar texto en el proyecto

`⇧⌘G` busca un texto en los ficheros del proyecto mientras escribes, en segundo plano. `↑↓` eligen y `↩` abre el fichero por esa línea. Se saltan los ficheros que Git ignora, los binarios y los muy grandes.

Tanto aquí como en `⌘F`, tres botones distinguen mayúsculas, buscan palabras completas o usan expresiones regulares. Sin el primero, las mayúsculas solo cuentan si escribes alguna.

#### Cómo se leen los ficheros

`git status` (sin `--ignored`, que recorre lo ignorado: 25 veces más lento) y `git check-ignore` solo con lo que se ve, en otro hilo (~20 ms); las carpetas se leen al desplegarlas.

### Agentes y actividad

Pulsa `⌘J` para saltar al agente que te necesita. Con `⇧⌘A` ves todas las sesiones y con `⇧⌘U` consultas el uso.

#### Interpretar la actividad de las pestañas

**Actividad en las pestañas**: mientras un comando trabaja, su pestaña lleva un indicador que gira (también la activa; con paneles divididos basta uno). Los programas a pantalla completa (vim, htop, less…) no cuentan.

**Claude Code y Codex** comunican su estado mediante `OSC 7501`. Cuando necesitan un permiso o una respuesta, aparece un punto amarillo sobre el icono. En macOS, el Dock indica cuántos paneles te esperan.

Si Codex abre un formulario o su última respuesta visible acaba en pregunta, la barra lateral muestra **Espera tu respuesta** junto a la pregunta. La cola se pausa para que puedas contestar. Pulsa `⌘J` para ir al panel.

Si termina un turno en otra pestaña, sale el punto verde (o rojo) y, si tardó y la ventana está en segundo plano, el aviso en el Dock. También entiende la barra de progreso `OSC 9;4` (ConEmu, Windows Terminal).

**Título de la pestaña**: la carpeta con la home abreviada, el comando en marcha y el título del programa sin su indicador animado (Claude Code pone el tema de tu petición): `~/Dev/midterm · claude · Arreglar los tests de login`. Se omite lo que no aporta (el «Claude Code» inicial, carpeta o comando repetidos). Si no cabe, el final se desvanece y al pasar el ratón se desliza para leerlo entero.

#### Identificar los agentes compatibles

<!-- agents --> Claude Code, Codex, Gemini CLI, Antigravity, GitHub Copilot CLI, opencode, Grok Build, Pi, Amp, Cline, Goose, Hermes Agent, Junie, Kilo Code, Kimi, Kiro, MiniMax CLI, Mistral Vibe, OpenClaw y Qwen Code.

La pestaña muestra el logo del agente junto al botón de cerrar. Midterm reconoce Antigravity como `agy`, MiniMax CLI como `mmx` y Grok Build como `grok`, `agent` o `cursor-agent`.

Se detecta por el proceso del terminal (vale con alias, `npx`, scripts o sin integración con la shell) y, mientras no cambie el programa, cuesta una llamada al sistema. Los monocromos toman el color del título y los de color llevan el suyo. Son los SVG oficiales, que midterm rellena sin dependencias.

#### Abrir los paneles de actividad

**Paneles inteligentes** (los tres botones de arriba a la derecha): agentes, servidores web y procesos. Son paneles de la pestaña en una columna a la derecha (agentes, puertos y procesos, de arriba abajo): se redimensionan, se mueven con `⌘⌥`+flechas, se pliegan y se cierran con `⌘W`. Su botón los vuelve a cerrar.

#### Ver sesiones y cuentas

- **Agentes** (`⇧⌘A`): los de todas las pestañas y ventanas, primero los que te necesitan.
- De Claude Code (`OSC 7501`) se ve si trabaja y desde cuándo, qué hace («Revisando src/app.rs»), sus subagentes, si espera un permiso o una respuesta, o si terminó (bien o con error). Con Codex también se ve si trabaja, espera o ha terminado. Gemini CLI, opencode y Amp se reconocen por su proceso y se muestran activos o en reposo.
- Clic (o `↩`) lleva a su panel; `s` (o ■) le manda `Esc`. En la barra lateral, clic central (o `e`) lo archiva, como al cerrar una pestaña.
- Sobre **Archivadas** aparecen los iconos de los agentes con sesión iniciada. El círculo muestra el porcentaje semanal o mensual disponible. Un guion indica que falta el dato. Pulsa el icono para ver el consumo y la próxima renovación en hora local. Con el foco en la barra, `Tab` recorre las cuentas y `Esc` cierra el detalle.
- La opción **Cuotas de los agentes** está activada por defecto. Mientras la barra lateral está visible, Midterm consulta periódicamente las cuentas configuradas. Puede ejecutar órdenes de los agentes y consultar a sus proveedores con tus sesiones existentes. Para ocultar las cuentas y detener las nuevas consultas, desactiva la opción en Preferencias o usa `agent_quotas = false`. Las estadísticas locales, MCP y las actualizaciones de agentes funcionan por separado.

#### Ver los puertos abiertos

- **Puertos** (`⇧⌘L`): tus servidores web con título de la página, framework (Vite, Next.js, Astro…), comando, carpeta y pestaña que lo lanzó (clic para ir); avisa si escucha en todas las interfaces («visible en la red»).
- `↩` lo abre en el navegador de midterm, `c` copia la URL y `x` (o la papelera) lo para sin preguntar: «Parando…» hasta que suelta el puerto y a los 2 s se mata (`x` otra vez, ya).
- Los no web (bases de datos, inspector de Node, AirPlay…) van plegados abajo (`a`).
- Se leen con libproc cada 3 s, solo con el panel visible; cada puerto nuevo se sondea una vez por HTTP (Redis, Postgres y compañía, nunca).

#### Configurar avisos

- **Avisos**: si un agente que no ves te necesita o termina, sale una tarjeta arriba a la derecha (clic o `⌘J` para ir) y el botón de agentes cuenta los que esperan. En segundo plano es un aviso de macOS (te lleva al panel) y, si te espera, rebota el Dock. `agent_notifications = false` quita los de macOS. `⌘J` salta siempre al agente que más te necesita.

#### Actualizar agentes

- **Agentes al día** está activado por defecto. Cada seis horas los agentes instalados ejecutan su propia orden de actualización en segundo plano (`claude update`, `codex update`, `opencode upgrade`…).
- Si alguno sube de versión (también por su cuenta), una tarjeta muestra la anterior y la nueva, sus primeros cambios y cuántos más; pulsarla abre las notas en el navegador de midterm (releases de GitHub de Claude Code, Codex, Copilot CLI, opencode, Kimi, Goose, Pi, Hermes Agent y OpenClaw; del resto, solo la versión).
- En segundo plano es un aviso de macOS y la tarjeta te espera.
- El registro `agent-updates.log` y las versiones `agent-versions.json` están en la carpeta de datos.
- Puedes desactivarlo en Preferencias o con `update_agents = false`.

#### Localizar y detener un proceso

- **Procesos** (`⇧⌘M`): CPU (% de un núcleo) y memoria (huella física), como el Monitor de Actividad, tiempo en marcha, comando o app dueña (los ayudantes de Chrome son «Google Chrome»), carpeta, puertos, pid y pestaña que lo lanzó (clic para ir).
- Arriba, CPU total y RAM usada («RAM 18/36 GB», amarilla o roja con presión de memoria).
- Escribe para buscar por nombre, comando, carpeta, pid o puerto: elige el que mejor encaja, `⏎` va a su pestaña y `Esc` borra.
- Orden por CPU, memoria o recientes (`⇥` o clic en la columna).
- `⌘⌫` (o la papelera) lo para como en puertos (`⌘⌫` otra vez o `⇧⌘⌫`, lo mata ya). midterm y `loginwindow` no se pueden parar; los de macOS salen atenuados.
- libproc cada 2 s (~3 ms), solo con el panel visible. Los de otros usuarios no salen: macOS no deja leerlos sin privilegios.
- `midterm --agents --ports --procs` abre con esos paneles puestos.

#### Consultar el uso de los agentes

- **Uso de los agentes** (`⇧⌘U`, icono de la gráfica o paleta): lo gastado en 7, 30, 90 días o siempre (`←→` o `1`…`4`): tokens de entrada (y de caché) y de salida (y por turno), tareas y tiempo de agente con su evolución; tokens por día (entrada arriba, salida abajo, escalas distintas; por semanas si no caben), cuándo trabajan (día × hora), modelos, agentes y tareas que más gastan, proyectos, herramientas, compactaciones, subagentes, líneas cambiadas y coste a precio de API.
- Al pasar el ratón, el detalle; clic en un agente filtra (`Esc` lo quita; otra vez, cierra).
- Lee los registros locales de Claude Code, Codex, Grok Build, Copilot, Antigravity, Junie y OpenCode, cada fichero una vez, con caché en `stats.json`: abre en milisegundos (`r` relee). No envía nada.

### Navegador y MCP

**Navegador**: las direcciones web de la salida (`Local: http://localhost:5173`, el enlace de un PR…) se subrayan al pasar el ratón y un clic las abre en tu navegador.

A su derecha llevan dos botones: el globo la abre en el navegador de midterm (un panel a la derecha; si la pestaña ya tiene uno, lo reutiliza) y la flecha, en tu navegador. Con sitio libre a la derecha se ven siempre; si no, al pasar el ratón por la dirección. `0.0.0.0` y `[::]` se abren como `localhost`.

#### Usar el navegador integrado

Es un `WKWebView` (el motor de Safari, ya en macOS: 0 MB en el `.app` frente a ~250 de Chromium; sus procesos, ~50 MB con una página sencilla, solo existen desde que abres el primero).

Barra: atrás, adelante, recargar, dirección (clic o `⌘L`; `3000` o `:3000` es `localhost:3000` y `/ruta`, el mismo servidor), abrir fuera y cerrar.

Con la página enfocada, los `⌘` son de midterm salvo los de editar (`⌘C/V/X/A/Z`); `⌘R` recarga, `⌘.` detiene, `⌘+`/`⌘-`/`⌘0` hacen zoom y `⌥⌘I` abre el inspector. Los `target="_blank"` locales se abren en el panel y los de fuera, en tu navegador, siempre tras un clic: una página no puede abrirlos sola.

#### Conectar un agente por MCP

**Herramientas MCP** está activado por defecto. Permite que los agentes dentro de Midterm lean lo que aparece en otros paneles, incluidos datos sensibles. En macOS también pueden controlar el navegador integrado. Si vas a trabajar con un proyecto o agente que no conoces, desactiva la opción en Preferencias o con `agent_tools = false` antes de abrirlo.

El navegador integrado conserva tus sesiones iniciadas, así que un agente puede actuar en esos sitios como si fueras tú. El texto de una página o de otro panel también puede intentar darle instrucciones: revisa lo que hace donde tus cuentas importen. La barra del navegador muestra **Agente activo** mientras alguno usa la página.

Para que no tengan acceso a esas sesiones, activa **Navegador aislado** en Preferencias o con `isolated_browser = true`. El navegador empieza entonces sin cookies ni sesiones guardadas, como una ventana privada, y olvida las nuevas al cerrar su último panel. Al cambiar la opción, las páginas abiertas se vuelven a cargar. Tus sesiones guardadas siguen ahí si la desactivas.

Midterm registra su servidor MCP una vez por usuario en Claude Code, Codex, Grok Build, Antigravity, Copilot CLI, opencode y Pi, si están instalados. Reinicia las sesiones de agente que estuvieran abiertas. Si lo quitas de un agente, Midterm respeta esa decisión salvo que muevas la aplicación. Encontrarás `mcp-agents.json` y `mcp-agents.log` en la carpeta de datos.

En otros agentes, configura como servidor stdio el ejecutable de Midterm con el argumento `mcp`. Al desactivar la opción se bloquean al momento las llamadas nuevas, incluso en las conexiones abiertas. Se conservan las entradas de configuración de los agentes. Si arrancas con la opción desactivada, Midterm omite el registro y no abre el servidor MCP.

#### Consultar las herramientas MCP

- `list_panes`: paneles de todas las ventanas con su carpeta, lo que ejecutan y la dirección de los navegadores.
- `read_pane`: últimos bloques de un terminal (comando, código de salida, duración y salida; lo que sigue en marcha, con lo que lleva) o sus últimas líneas.
- `browser_navigate`: carga (o recarga) una dirección y espera a que termine. Sin navegador en la pestaña del agente, abre uno al lado sin quitarte el foco.
- `browser_snapshot`: esquema en texto de lo visible (encabezados, texto, enlaces, botones, campos e imágenes) o el HTML de un selector.
- `browser_click`: hace clic en un elemento por referencia, texto visible o selector CSS. Espera a que esté listo y dice qué cambió.
- `browser_fill`: rellena un campo y, si se pide, envía el formulario. También vale para listas, casillas y campos de React, Vue, Svelte o Angular.
- `browser_press`: pulsa una tecla o un atajo.
- `browser_scroll`: desplaza la página o lleva un elemento a la vista.
- `browser_wait`: espera a un elemento, un texto, una dirección o a que la red quede inactiva.
- `browser_batch`: encadena hasta 20 de estos pasos en una llamada y se detiene en el primero que falla.
- `browser_screenshot`: captura la vista al 75 % o un elemento a tamaño completo. Usa `scale: 1` para ver la vista a tamaño completo.
- `browser_console`: `console.*`, errores sin capturar, promesas rechazadas y recursos que no cargan.
- `browser_network`: peticiones `fetch` y `XMLHttpRequest`, con su estado y duración.
- `browser_eval`: ejecuta JavaScript (con `await`) y devuelve el resultado en JSON, para lo que no cubren las demás.

#### Ahorrar tokens al comprobar una página

`browser_navigate` devuelve controles con referencias como `@e3`. Las acciones siguientes cuentan qué ha cambiado. Si ya conoces los pasos, agrúpalos con `browser_batch`. El lote confirma los pasos completados juntos y conserva los avisos. Puedes terminarlo con `snapshot` para elegir qué leer. Este ejemplo busca, espera los resultados y devuelve solo el contenido de la lista.

```json
{"steps":[{"tool":"fill","text":"Buscar","value":"midterm","submit":true},{"tool":"wait","selector":"#resultados"},{"tool":"snapshot","selector":"#resultados","max_chars":800}]}
```

- Con `snapshot: false` se omite el resumen automático. Los errores y los pasos de lectura explícitos se mantienen. Si el agente cancela una espera o un lote, los pasos pendientes se descartan.
- En `browser_snapshot`, usa `interactive: true` para ver los controles y mensajes de estado o `filter: "Factura 23"` para localizar una fila con sus botones. La vista completa incluye las URL, las opciones y los valores de los campos, salvo las contraseñas.
- Usa `changes: true` en `browser_snapshot`, `browser_console`, `browser_network` o `read_pane` para ver las novedades desde la última consulta de ese agente al mismo panel con los mismos filtros. La primera consulta establece la referencia. En un terminal con integración de shell recibirás la salida añadida y los cambios de estado del comando. Si se reescribe la salida, volverás a ver el bloque actual.
- Las lecturas de paneles, esquemas, HTML y resultados de JavaScript muestran hasta 6000 caracteres por defecto. La consola y la red muestran los últimos 3000. Ajusta `max_chars` hasta 60 000. Para continuar un esquema o HTML, repite la consulta con el `offset` indicado.
- Para diagnosticar un fallo usa `errors_only: true` en la consola o `failed_only: true` en la red. Los registros agrupan las repeticiones consecutivas. En la red verás la cantidad y el intervalo de latencias para cada grupo de peticiones con el mismo resultado.

#### Cómo funciona la conexión

El navegador no tiene que verse: mientras un agente lo usa (y hasta 2 min después de su última herramienta), la página sigue pintando, animándose y reproduciendo vídeo aunque esté en otra pestaña, plegada, bajo el panel de cambios o con la ventana detrás de otra app, así que las capturas y las pruebas de reproducción funcionan. Luego vuelve a pararse, como una pestaña de fondo. Solo con la ventana minimizada o midterm oculto (`⌘H`) no hay capturas.

Escucha en un socket Unix de tu carpeta temporal, solo legible por tu usuario (`MIDTERM_SOCKET` en cada panel), y solo atiende a procesos que descienden de la shell de un panel, así sabe qué panel llama. Fuera de midterm, `midterm mcp` no ofrece herramientas, así que tenerlo registrado no molesta.

### Vista previa de ficheros

**Vista previa de ficheros** (como Quick Peek de better-claude): al pasar el ratón por una ruta existente en la salida (`ls`, `git status`, un error del compilador, una respuesta de Claude Code…) se subraya y se abre al lado una tarjeta con su contenido, sin quitar el foco:

- **Código o texto**: las primeras 20 líneas, numeradas y coloreadas, sin la sangría común, con lenguaje, líneas y tamaño. Con `ruta:42` (o `ruta:42:7`) enseña las de alrededor y resalta la 42.
- **Imágenes, vídeos, PDF, fuentes…**: la miniatura de Quick Look; sin ella (un `.zip`, una app), el icono del Finder.
- **Carpetas**: sus primeras entradas y cuántas tiene.

#### Resolver las rutas

Las rutas relativas se buscan en la carpeta de la shell y en las que recibe el comando (tras `ls src`, `app.rs` es `src/app.rs`). Entiende `~/`, comillas, paréntesis y puntuación alrededor, `a/` y `b/` de `git diff`, direcciones `file://` con su línea (`#L42` o `:42`), rutas partidas por el ajuste de línea y nombres con espacios en las columnas de `ls`.

#### Abrir, editar y guardar un fichero

Clic en una carpeta: `cd carpeta` en el prompt (con algo en marcha, la abre en el Finder).

Clic en código o texto (Markdown, JS/TS, HTML, CSS, Rust, JSON…): lo abre en un visor de midterm donde se edita (`ruta:42`, en esa línea; hasta 4 MB, los mayores solo lectura), seleccionando con el ratón o `⇧` y deshaciendo con `⌘Z`.

Sus atajos llevan `⌘`: `⌘F` busca (`⏎`/`⇧⏎` o `⌘G`/`⌘⇧G`; clic en el texto vuelve a editar), `⌘E` amplía o acopla, `⌘R` recarga sin pisar lo no guardado, `⌘S` guarda y `Esc` cierra guardando.

También guarda al cambiar de fichero, hacer clic en el terminal o salir. Si otro programa cambió o borró el archivo, Midterm mantiene abierto el editor y avisa. Para sobrescribir esa versión o volver a crear el archivo, pulsa Guardar (`⌘S` en macOS, `Ctrl+S` en Linux y Windows). Si vuelve a cambiar, Midterm te avisará de nuevo.

Si al salir queda algo que no se puede guardar, Midterm no se cierra y dice por qué. Vuelve a salir para irte de todos modos: lo editado queda en una copia en `recovered/`, dentro de la carpeta de datos, y al abrir te avisa. Lo mismo si se apaga el equipo. Un enlace simbólico se edita en su destino si está en el mismo repositorio (o, fuera de uno, en la misma carpeta); si no, es de solo lectura.

Otros ficheros se abren con su app. En lo que escribes, el clic sigue moviendo el cursor. `⌘`+clic: en el Finder; `⌘⌥`+clic: con su app.

Si un programa usa el ratón (muchos agentes y editores), el clic es suyo: ahí la vista previa sale con `⌘` y `⌘`+clic abre la ruta o el enlace a un fichero en el visor, en su línea. `⌘⌥`+clic, con su app.

#### Desactivar la vista previa

La tarjeta se cierra al apartar el ratón, escribir o desplazarte, y no sale en programas con ratón (vim, htop…). Lectura y miniaturas en otro hilo, con caché pequeña. `file_preview = false` lo desactiva.

### Editor de código

Al abrir un fichero desde el árbol ya puedes escribir. La barra inferior permite deshacer, rehacer y pedir sugerencias con un clic.

| Atajo | Acción |
| --- | --- |
| `⌘Z` / `⇧⌘Z` o `⌘Y` | Deshacer / rehacer. En Linux también puedes usar `Ctrl+Z` / `Ctrl+Mayús+Z` o `Ctrl+Y`. |
| `Ctrl+Espacio` o `⌥Esc` | Pedir sugerencias. También aparecen al escribir. Elige con `↑↓`, acepta con `Tab`, `↩` o clic y cierra la lista con `Esc`. |
| `F8` / `⇧F8` | Ir al error siguiente / anterior. También puedes pulsar el contador o pasar el ratón por la línea para leer un mensaje largo. |
| `⌘/` | Comentar o descomentar líneas en lenguajes con comentario de línea. |
| `⌥↑↓` / `⇧⌥↑↓` | Mover / duplicar la línea o el bloque seleccionado. |
| `⌘↩` / `⇧⌘↩` | Insertar una línea debajo / encima. |
| `Tab` / `⇧Tab` | Aumentar / reducir la sangría de un bloque. |

#### Sugerencias y diagnósticos

El editor sugiere palabras del lenguaje y nombres del fichero. Para ficheros editables de hasta 512 KiB, analiza en segundo plano el texto sin guardar y marca errores de sintaxis en JS, JSX, TS, TSX, Rust, Python, Go, HTML, CSS, JSON y TOML.

Si encuentra Node y una instalación global de TypeScript o la que incluye VS Code, también comprueba tipos y sugiere miembros en JS y TS. Usa `MIDTERM_NO_TYPESCRIPT=1` para desactivar ese servicio local. En modo directo oculta las sugerencias y el texto de los errores.

### Control remoto

1. Deja el equipo encendido. Puedes conectarte desde otra red sin abrir puertos.
2. Pulsa el icono del móvil arriba a la derecha o elige **Control remoto** en la paleta. Si ya está activo, pulsa **Mostrar QR**.
3. Escanea el código QR con la cámara del móvil.
4. En iPhone, los avisos solo llegan con la web en la pantalla de inicio. Pulsa **Preparar** en la tarjeta «Avisos» y luego **Compartir › Añadir a pantalla de inicio**. El icono guarda el acceso a tu equipo. Si se abre sin vincular, pega el enlace de **Copiar enlace**.

El control remoto funciona con una sola copia de Midterm a la vez. Si abres otra, espera su turno y lo toma al cerrar la primera. Si otro equipo usa el mismo enlace, el último que se conecta se queda con los móviles y el anterior te avisa. Para recuperarlos, abre la tarjeta del móvil.

#### Aprobar tareas desde el móvil

En el móvil ves tus agentes y terminales, primero los que te necesitan, con Aprobar (`⏎`) y Rechazar (`esc`) a un toque; dentro de una sesión, la pantalla en vivo con su historial, teclas (`esc`, `tab`, flechas, `⌃C`…), un campo para escribir al agente (si está trabajando, el mensaje va a la cola) y un modo de tecleo directo.

Aprobar y Rechazar solo aparecen cuando la tarjeta enseña la orden entera. Si es muy larga, el agente la recorta o Midterm no reconoce la pregunta, abre la sesión y responde ahí con las teclas. Mientras un agente espera un permiso no se le mandan mensajes, porque el `⏎` lo aprobaría: el texto vuelve al campo del móvil.

Con los agentes que no comunican su estado (opencode, Kimi, Gemini CLI…), Midterm mira si en pantalla parece haber una pregunta. Si la hay, tampoco manda el mensaje y te avisa; como puede equivocarse, al enviarlo otra vez antes de un minuto sale igualmente. Con ellos no se usa la cola: el mensaje se envía aunque estén trabajando.

«Ajustar al móvil» adapta el panel al ancho del teléfono mientras lo miras y lo devuelve al salir.

Si un agente te necesita o termina y llevas 45 s sin actividad, llega un aviso al móvil (no si tienes la web delante).

#### Revocar el acceso desde el equipo

Cuando se conecta un móvil, Midterm oculta el QR y actualiza el contador junto al icono del móvil. Si no reconoces una conexión o has compartido el enlace, pulsa **Revocar acceso** arriba a la derecha (**Revocar** en ventanas estrechas). También puedes abrir la paleta con `⌘P` y buscar **Revocar acceso móvil**.

Un clic desconecta a **todos los móviles**, invalida el QR y el enlace, y desactiva el control remoto. Puedes revocar aunque ya no haya nadie conectado. Para volver a vincular un móvil, pulsa el icono del móvil y escanea el QR nuevo.

**Código nuevo** cambia el QR sin apagar el control remoto. Ambas opciones cancelan los mensajes del móvil que siguen en la cola del agente. **Desvincular este móvil** solo borra la vinculación del navegador actual.

#### Cifrado y desvinculación

**El QR y el enlace dan control completo de tus terminales.** Mantenlos en privado. El modo directo oculta el QR y bloquea la copia del enlace. La web elimina la clave de la barra de direcciones al abrirse. Los mensajes viajan cifrados de punta a punta con AES-256-GCM. El relé no recibe la clave, pero sirve la web que la usa: elige uno de confianza.

Si el reloj del móvil va mal, la web usa la hora del equipo. Si falta un mensaje por el camino, la conexión empieza de nuevo.

Mientras esté activo, el Mac no se duerme solo (`caffeinate -i`).

Cuando es posible, el navegador guarda una clave no exportable en IndexedDB. Si bloqueas el almacenamiento, la vinculación dura mientras mantengas la pestaña abierta y no hay avisos push. La aplicación guarda la vinculación en `remote.json` en la carpeta de datos en macOS y Linux. Windows usa `remote.dat` protegido por DPAPI. Usa `MIDTERM_REMOTE_RELAY` para elegir tu propio relé HTTPS de confianza.

### Modo directo

**Modo directo** (vídeos y directos): Preferencias → Directo, «Modo directo» en la paleta o `stream_mode = true`.

#### Qué datos se ocultan

- **Tapa secretos** con una pastilla gris, en la salida y al escribir: claves conocidas (`sk-…` de OpenAI y Anthropic, `ghp_…`, `AKIA…`, Stripe, Slack, Google, Hugging Face, npm…), JWT, `Bearer …`, contraseñas en URL (`postgres://usuario:CONTRASEÑA@…`), valores con nombre de secreto (`API_KEY=…`, `"password": "…"`, `--token …`), un `.env` volcado entero (`cat .env`, `env`, con bordes de `bat` o en un diff) y claves privadas (`-----BEGIN … PRIVATE KEY-----`). También en vista previa (`.env`, `id_ed25519`), cambios, historial, paleta, pestañas y procesos. Tapa de más antes que de menos: `max_tokens: 4096` o un hash de git se ven, pero algún `token: valor` de código puede taparse.

#### Texto y teclas en pantalla

- **Agranda el texto** a `stream_font_size` (18 pt por defecto).
- **Enseña las teclas que pulsas** abajo en el centro, como KeyCastr: los atajos como teclas (`⌘` `T`, `⌃` `C` ×2, `esc`) y lo escrito en el prompt como texto, que se desvanece a los 1,6 s. Lo tecleado dentro de un programa no sale (puede ser una contraseña), ni nada mientras uno pide una sin eco (`sudo`, `ssh`). Se apaga sin salir del modo con «Enseñar las teclas» (Preferencias → Directo), «Enseñar/ocultar las teclas» en la paleta o `stream_keys = false`.

### Preferencias y terminal

**Preferencias** (`⌘,`): idioma (el del sistema, o inglés si no es español; `language = "en" | "es"` lo fija), tema, fuente, tamaño, interlineado, margen, cursor (forma y parpadeo), opacidad y desenfoque del fondo, historial, sugerencias, Option como Alt, copiar al seleccionar, atenuar paneles, vista previa de ficheros y aviso al terminar.

Se aplican al momento y se guardan en `config.toml` tocando solo su línea, así que tus comentarios se quedan.

En Tema y Fuente, `↩` abre una lista con buscador: `↑↓` prueba cada opción en vivo, `↩` la elige y `Esc` deja la que tenías. Las fuentes son las monoespaciadas instaladas.

#### Compatibilidad del terminal

Por defecto, Midterm te pide permiso cuando un programa intenta leer el portapapeles mediante OSC 52. **Aprobar** comparte el contenido una sola vez con el panel del aviso. Si lo rechazas o cierras, el programa no recibe el contenido.

**Permitir siempre en todos los paneles** guarda `clipboard_read = "allow"`. Responde a esa petición y permite que cualquier programa de cualquier panel lea el portapapeles en el futuro sin avisar. Las demás peticiones pendientes se descartan. En **Preferencias → Lectura del portapapeles (OSC 52)** puedes volver a **Preguntar** (`"ask"`) o **Rechazar** (`"deny"`) todas las lecturas.

**Y además**: enlaces OSC 8, arrastrar ficheros pega su ruta, aviso en el Dock al terminar un comando largo con la ventana en segundo plano y recarga de `config.toml` al volver a la ventana.

**Imágenes**: Midterm enseña las que envían los programas con el protocolo gráfico de Kitty o con Sixel (`chafa`, `timg`, `yazi`…). Por seguridad no abre los ficheros que le indique un programa: la imagen tiene que llegar por el terminal. No se guardan con la sesión.

**Teclado de Kitty** (CSI u): los programas que lo piden distinguen combinaciones como `⇧↩` o `⌃I`. Al terminar cada comando, el teclado vuelve a la normalidad aunque el programa se haya cerrado de golpe.

**Campana**: desactivada por defecto. `bell = "visual"` hace un destello en el panel y `"sound"`, el sonido del sistema.

**Pegar varias líneas** en un programa que las ejecutaría según llegan pide confirmación. `confirm_multiline_paste = false` lo quita.

**Compatibilidad**: truecolor, cursiva y negrita, subrayado ondulado y de colores, CJK y emoji, ratón (vim, htop, lazygit…), bracketed paste, portapapeles OSC 52, actualizaciones sincronizadas y scroll por regiones (Claude Code solo los usa en terminales que conoce, salvo con `CLAUDE_CODE_FORCE_SYNC_OUTPUT`, que midterm pone en cada pestaña), XTVERSION, eventos de foco por panel (sin foco, Claude Code anima a medio ritmo y no prepara la sugerencia del siguiente prompt), estado de Claude Code (OSC 7501), barra de progreso (OSC 9;4), IME y teclas muertas (tildes con teclado español). Los caracteres de caja y de bloque los dibuja midterm para que encajen sin huecos.

## Atajos

| Atajo | Acción |
|---|---|
| `⌘T` | Nuevo espacio |
| `⌘D` | Nueva ventana (terminal) en el espacio, en el mismo directorio |
| `⌥⌘D` / `⇧⌘D` | Dividir a la derecha / hacia abajo |
| `⌘W` / `⌘⇧W` | Cerrar panel / pestaña |
| `⌘Z` | Con el ratón sobre la barra de pestañas, reabre la última tarjeta o pestaña cerrada: en los 5 s siguientes vuelve tal cual, con sus procesos; después, con su salida y la conversación del agente reanudada. Luego, «Reabrir lo último cerrado» en la paleta |
| `⌘⌥` + flechas | Moverse entre paneles |
| `⌥⇥` / `⌥⇧⇥` | Ventana siguiente / anterior del espacio |
| `⌘]` | Panel siguiente |
| `⌃⌘` + flechas | Redimensionar el panel activo |
| `⌃⌘0` | Igualar los paneles |
| `⇧⌘↩` | Ampliar el panel / restaurar la pestaña |
| `⌥⌘F` | Hacer flotar el panel / devolverlo al mosaico |
| `⌘1`…`⌘9`, `⌃⇥`, `⌘⇧←/→` | Cambiar de pestaña |
| `⌘P` | Paleta de comandos e historial |
| `⌘E` | Panel de cambios (git diff) |
| `⇧⌘E` | Ficheros del proyecto (en la barra lateral) |
| `⇧⌘A` / `⇧⌘L` / `⇧⌘M` | Panel de agentes / puertos / procesos |
| `⇧⌘U` | Uso de los agentes |
| `⌘J` | Ir al agente que te necesita |
| `⌘L` / `⌘R` (navegador) | Escribir la dirección / recargar |
| Clic en una ruta | Entrar en la carpeta (`cd`) o abrir el fichero |
| `⌘`+clic en una ruta | Mostrarla en el Finder (`⌘⌥`+clic: abrirla). En un programa que usa el ratón, leerla en el visor |
| `↑` (en el prompt) | Historial: `↩` ejecutar, `⇥` editar, `Esc` cerrar |
| `⇥` o `→` (con sugerencia) | Aceptarla (`⌥→`: palabra a palabra) |
| `⌘F`, `↩` / `⇧↩` | Buscar en el panel, coincidencia anterior / siguiente |
| `⇧⌘F` | Buscar agentes (en la barra lateral) |
| `⇧⌘G` | Buscar texto en los ficheros del proyecto |
| `⌥⇧⌘B` | Escribir en todos los terminales del espacio |
| Botón derecho | Menú del terminal, la pestaña o el fichero |
| `⌘↑` / `⌘↓` | Bloque anterior / siguiente |
| `⌘C` | Copiar selección (o salida del bloque seleccionado) |
| `⌘⇧O` / `⌘⇧C` | Copiar salida / comando del bloque |
| `⌘V` | Pegar |
| `⌘K` | Limpiar pantalla e historial |
| `⌘A` | Seleccionar todo |
| `⌘+` / `⌘-` / `⌘0` | Tamaño del texto |
| `⌘N` | Nueva ventana |
| `⌃⌘F` o `⌘↩` | Pantalla completa |
| `⌘,` / `⌘⌥,` | Preferencias / editar `config.toml` |
| `⌘` + clic | Abrir enlace |
| Doble / triple clic | Seleccionar palabra / línea |

## Actualizar Midterm

Midterm consulta GitHub al arrancar y cada seis horas. Con `check_updates = false` desactivas las consultas automáticas. Puedes buscar versiones manualmente desde la paleta. Al pulsar **Actualizar** se descarga y verifica el paquete antes de reiniciar. Guarda tu trabajo primero porque al reiniciar se detienen los procesos de la terminal.

En macOS se comprueban la suma del ZIP, la versión, la firma Developer ID y la evaluación de Gatekeeper. En Windows y Linux se valida la firma OpenPGP con `gpgv` y se compara la suma del paquete con la del manifiesto firmado. Sin verificador o sin permisos de escritura, el botón ofrece la descarga manual. Si instalaste Midterm desde apt, dnf, zypper o pacman, usa ese gestor para actualizarlo.

## Configuración

Usa `⌘⌥,` para crear y abrir el archivo de configuración y `⌘,` para abrir Preferencias. En Linux y Windows los atajos son `Ctrl+Alt+,` y `Ctrl+Mayús+,`, respectivamente.

| Sistema | Configuración | Datos y sesiones |
| --- | --- | --- |
| macOS | `~/.config/midterm/config.toml` | `~/Library/Application Support/midterm` |
| Linux y WSL2 | `~/.config/midterm/config.toml` | `~/.local/share/midterm` |
| Windows | `%APPDATA%\midterm\config.toml` | `%LOCALAPPDATA%\midterm` |

Si defines una ruta absoluta en `XDG_CONFIG_HOME`, Midterm la usa como base para la configuración. En Linux respeta también `XDG_DATA_HOME` para los datos. Si el archivo contiene errores, la aplicación abierta mantiene los últimos ajustes válidos. Si el archivo no se puede leer al arrancar, se omiten las actualizaciones automáticas, el acceso de agentes y la restauración de la sesión. La sesión anterior queda protegida.

```toml
# font_family = "Hack"         # incluida en macOS y Linux
font_size = 13.0
line_height = 1.25
padding = 16.0
scrollback = 5000          # lo que más memoria usa
theme = "dark"             # "dark" | "light" (Geist: «Vercel Dark» / «Vercel Light»)
option_as_alt = "none"     # "none" | "left" | "right" | "both"
shell_integration = true
prompt = "midterm"         # "midterm" (chips: carpeta, rama y cambios) | "shell" (el tuyo); en paneles nuevos
dim_inactive_panes = true
copy_on_select = false
history_menu = true        # ↑ en el prompt abre el historial (⌃P sigue siendo el de zsh)
autosuggest = true         # sugerencia tenue del historial; ⇥ o → la aceptan (en paneles nuevos)
file_preview = true        # ratón sobre una ruta: vista previa; clic entra o la abre; ⌘+clic, Finder
cursor_style = "block"     # "block" | "beam" | "underline"
cursor_blink = true        # fundido suave; fijo tras 30 s sin actividad o si el programa lo pide
animations = true          # false: sin transiciones, fundidos ni hover (los indicadores de actividad sí giran); el cursor parpadea sin fundido
notify_after_secs = 10.0   # inf = no avisar nunca
agent_notifications = true # aviso de macOS cuando un agente te necesita o termina (con midterm delante, en la ventana)
update_agents = true       # ejecutar la actualización de cada agente
agent_quotas = true        # consultar las cuotas de la barra lateral
agent_tools = true         # permitir el acceso MCP a otros paneles
isolated_browser = false   # macOS: navegador integrado sin cookies ni sesiones guardadas
check_updates = true       # buscar nuevas versiones de Midterm
restore_session = true     # guardar sesiones y salida del terminal
background_opacity = 1.0   # 0.3–1.0
background_blur = false    # desenfoca lo de detrás (con opacidad < 1)
stream_mode = false        # modo directo: tapa secretos, agranda el texto y enseña las teclas
stream_keys = true         # con el modo directo, enseña las teclas
stream_font_size = 18.0    # tamaño del texto con el modo directo
start_screen = true        # al abrir, la pantalla de los agentes; false abre un terminal
ligatures = true           # macOS: ligaduras (->, =>, !=, ===) si la fuente las trae
bell = "none"              # "none" | "visual" | "sound"
notification_sound = true  # sonido en los avisos del sistema
confirm_close = "never"    # "never" | "running" | "always"
confirm_multiline_paste = true # preguntar al pegar varias líneas que se ejecutarían solas
quake_mode = false         # macOS: mostrar u ocultar Midterm con quake_hotkey
quake_hotkey = "ctrl+`"    # se pulsa desde cualquier aplicación
quake_height = 0.45        # parte de la pantalla que ocupa (0.20–0.95)

[keybindings]              # tus atajos; "none" quita uno
# "cmd+shift+h" = "focus_left"

# [[snippets]]             # comandos o prompts que salen en ⌘P
# name = "Git status"
# command = "git status -sb"
# run = true               # ejecutarlo al elegirlo; si no, queda escrito

[colors]                   # opcional, sobre el tema elegido
# background = "#000000"
# accent = "#52a9ff"
# palette = ["#2a2a2a", ...16 colores]
```

Temas: `system` (claro u oscuro según macOS, y cambia solo), `dark` y `light` (Geist), `dracula`, `nord`, `one-dark`, `tokyo-night`, `catppuccin-mocha`, `catppuccin-latte`, `gruvbox-dark`, `gruvbox-light`, `rose-pine`, `rose-pine-dawn`, `kanagawa`, `solarized-dark`, `solarized-light`, `monokai-pro`, `everforest-dark`, `ayu-dark`, `github-dark`, `github-light`.

Para usar uno propio, guárdalo en la carpeta `themes/`, junto a `config.toml`, y elígelo por el nombre del fichero. Sirven los de Ghostty y los TOML con `background`, `foreground` y `palette`.

En `[keybindings]`, las acciones se escriben en inglés, como `split_right`, `close_pane`, `toggle_broadcast`, `focus_left` o `resize_up`.

Con teclado español deja `option_as_alt = "none"`: Option escribe `@ # | \ [ ] { } ~`, y `⌥←/→/⌫` funcionan igual.

## Integración con la shell

En **zsh** se activa sola: midterm lo arranca con un `ZDOTDIR` temporal que carga tu configuración y añade hooks que emiten OSC 133 (inicio de prompt, de lo que escribes y del comando, y fin con código de salida), sin tocar tus ficheros. Con `prompt = "midterm"` sustituye `PROMPT` y `RPROMPT` solo dentro de midterm; cada chip va entre un OSC privado (`OSC 7717;chip=<tipo>`) que midterm convierte en una marca sobre sus celdas. Con `prompt = "shell"` deja tu prompt (oh-my-zsh, p10k, starship…).

En **fish** (macOS y Linux) también se activa sola, sin tocar tu `config.fish`: bloques, historial y reanudación de agentes. Si añadiste el fragmento que recomendaba este manual, puedes quitarlo; mientras siga ahí, Midterm lo sustituye.

La orden de cada bloque va firmada con la clave que midterm da a cada panel en `MIDTERM_KEY` (`k=`): sin ella no entra en el historial de ↑ ni en «Repetir la última», para que lo que se muestra en el terminal (un `cat`, otra máquina por ssh) no pueda colar órdenes. Va codificada (`cmdline_url=`) para conservar los saltos de línea.

En macOS y Linux, **bash 4.4 o posterior** también marca el inicio y el fin de cada comando. El bash 3.2 incluido en macOS abre la terminal sin bloques. El prompt de Midterm, las sugerencias y el resaltado en la línea de comandos requieren zsh.

## Windows

### Instalar y verificar Midterm en Windows

Midterm funciona en Windows 10 desde la versión 1809 y en Windows 11. En [GitHub Releases](https://github.com/midudev/midterm/releases/latest) elige **x64** para Intel o AMD y **ARM64** para Windows en ARM. El MSI instala Midterm en `%LOCALAPPDATA%\Programs\Midterm`, crea el acceso directo en Inicio y registra los avisos. El EXE portátil se abre directamente. Los dos guardan los datos en `%LOCALAPPDATA%\midterm` y los ajustes en `%APPDATA%\midterm\config.toml`.

Los archivos de Windows no llevan firma Authenticode. Descarga `SHA256SUMS-windows` y `SHA256SUMS-windows.asc` de la misma versión. Importa la [clave pública](https://github.com/midudev/midterm/blob/main/assets/linux/midterm.asc) en GnuPG tras comprobar que su huella sea `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F`. Verifica la firma y compara la suma del archivo descargado con la de la lista firmada.

```powershell
gpg --verify .\SHA256SUMS-windows.asc .\SHA256SUMS-windows
Get-FileHash .\Midterm-*-windows-x64.msi -Algorithm SHA256
```

### Elegir una shell

Abre la paleta con `Ctrl+Mayús+P` y busca la shell. Por defecto se usa PowerShell 7 y, si falta, Windows PowerShell. Para cambiarlo, escribe `shell = "pwsh"`, `"powershell"`, `"cmd"`, `"git-bash"`, `"wsl"` o `"wsl:Ubuntu"` en `config.toml`. Git Bash requiere Git para Windows. WSL requiere una distribución instalada. PowerShell con PSReadLine y Git Bash admiten bloques de comandos. CMD y WSL abren una sesión básica.

Usa `--shell` para abrir una sesión independiente que conserve intacta la sesión guardada.

```powershell
$midterm = "$env:LOCALAPPDATA\Programs\Midterm\midterm.exe"
& $midterm --shell cmd --cwd "$env:USERPROFILE"
& $midterm --shell git-bash
& $midterm --shell wsl:Ubuntu
```

Los atajos son los mismos que en Linux. Midterm usa Direct3D 12 y pasa a CPU si no hay aceleración. Puedes forzar el modo CPU con `$env:MIDTERM_RENDER = 'cpu'` en PowerShell. Los enlaces se abren en el navegador habitual. El navegador integrado WebKit, el dictado, las ligaduras, el modo desplegable y el desenfoque de fondo son exclusivos de macOS. Para trabajar con agentes y puertos de una distribución Linux, también puedes ejecutar Midterm para Linux en WSLg.

## Lo que no hace (a propósito)

IA, cuentas, telemetría y pestañas nativas de macOS (cada una sería otra ventana con su contexto GL: más RAM).
