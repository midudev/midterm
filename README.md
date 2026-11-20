# midterm

Una terminal para macOS (27 o posterior) escrita en Rust que consume lo mínimo: sin login, sin IA, sin telemetría y sin Electron. Ofrece lo útil de Warp: bloques por comando, pestañas, paneles, paleta de comandos y edición de la línea con el ratón.

- **Ligera**: la app reserva ~2–3 MB de memoria propia al arrancar. El historial solo ocupa memoria cuando se llena (≈24 bytes por celda).
- **Rápida**: renderizado por GPU con Metal (atlas de glifos e instancias), sincronizado con el refresco de la pantalla y solo cuando cambia algo. En reposo usa 0 % de CPU: el cursor parpadea con un fundido suave pero se queda fijo tras 30 s sin actividad, y el indicador de las pestañas solo se mueve mientras algo trabaja. Al cambiar el tamaño de la ventana (arrastrando el borde, con el zoom o con «Rellenar»), cada paso sale ya pintado con el tamaño nuevo: el contenido acompaña a la ventana y el prompt baja pegado al borde.
- **Fiable**: la emulación VT la hace `alacritty_terminal`, el mismo núcleo de Alacritty y Zed.

## Instalar

Necesitas Rust (`curl https://sh.rustup.rs -sSf | sh`) y las Command Line Tools de Xcode (`xcode-select --install`).

```sh
./scripts/bundle.sh                 # compila y crea target/Midterm.app
cp -R target/Midterm.app /Applications/
```

O directamente `./scripts/install.sh`, que compila e instala (o actualiza) `/Applications/Midterm.app`.

Para probarla sin instalar durante el desarrollo, usa `cargo run --profile dev-fast`. Este perfil conserva optimizaciones y reutiliza la compilación anterior al editar código. Para probar la versión de distribución, usa `cargo run --release`.

Los tests van en debug: `cargo test` recompila en menos de 1 s tras un cambio y los ~190 tests tardan 0,1 s. Con `--release` cada cambio cuesta ~20 s (LTO completa y una sola unidad de código, para el binario de distribución), así que `cargo build --release` y `cargo test --release` quedan para medir rendimiento o tamaño; para comprobar que compila, `cargo check` o `cargo build`.

**Mientras desarrollas**, `./scripts/watch.sh start` deja un LaunchAgent que reinstala la app con `dev-fast` cada vez que cambia el código, los recursos o la configuración de compilación (también tras reiniciar el Mac). Avisa con una notificación cuando termina o si falla la compilación. Si Midterm está abierta no se cierra: la versión nueva se usa al reabrirla. `./scripts/watch.sh stop` lo desactiva, `status` dice si está activo y `log` muestra la salida. Sin argumentos vigila en primer plano.

## Lo que hace

**Bloques de comandos** (zsh, automático). Cada comando y su salida forman un bloque:

- Una línea fina separa los comandos y los que fallan se marcan con una barra roja y el fondo teñido de rojo.
- Al pasar el ratón por un bloque ves su duración y su código de salida (`✓ 1.2 s`, `✗ 1 · 0.3 s`).
- `⌘↑` / `⌘↓` recorren los bloques, `⌘C` copia la salida del bloque seleccionado y `⌘⇧C` copia su comando.
- Clic en el margen izquierdo para seleccionar un bloque.

**Prompt propio** (zsh, automático). Minimalista y sin depender de tu configuración: una fila de chips y debajo solo el cursor. La carpeta y el cursor aparecen enseguida. Git se consulta en segundo plano y, mientras responde, se muestran los últimos datos de esa carpeta si los hay. Los chips que necesiten una fila más esperan al siguiente prompt para que el texto y el cursor sigan en su sitio. Dentro de un repositorio git salen también la rama (o el commit, si estás en *detached HEAD*) y los cambios: `± 0` si está limpio, o los ficheros tocados y las líneas añadidas y borradas (`± 3 +12 -4`). Un chip nunca se parte: si no cabe en la fila pasa entero a la siguiente, y si no cabe ni solo no sale (también al redimensionar). Los chips (fondo, borde e iconos) los dibuja midterm, así que no necesitas una Nerd Font. Al abrir una pestaña o un panel, el cursor sale ya debajo del hueco de los chips y estos aparecen con un fundido rápido, así que nada pega un salto. Si prefieres el tuyo (starship, p10k…), pon `prompt = "shell"`.

**Edición tipo Warp**: haz clic en cualquier punto del comando que estás escribiendo y el cursor salta ahí. También `⌥←/→` por palabras, `⌘←/→` inicio y fin, `⌘⌫` borra la línea y `⇧↩` añade una línea nueva sin ejecutar (también en Claude Code). Mientras escribes, el comando se pone en verde si existe (programa, alias, función o builtin). Si ya usas zsh-syntax-highlighting, manda el suyo.

**Paneles redimensionables**: arrastra la línea que separa dos paneles (el cursor cambia al pasar por encima) o usa `⌃⌘` + flechas para mover el borde del panel activo. Doble clic en la línea reparte ese espacio a partes iguales y `⌃⌘0` iguala todos los paneles de la pestaña. Ningún panel baja de 12 columnas por 3 filas: si sigues estrechando una columna, se pliega en una pestaña vertical con el nombre de lo que ejecuta (y el indicador de actividad) y las demás columnas se quedan su sitio. Un clic en la pestaña, o llegar a ella con `⌘⌥` + flechas, la abre a un tamaño legible repartido con el resto de columnas; tirar de su borde también la abre. Plegada, el programa sigue con su tamaño, así que su salida no se reordena.

**Pestañas que se arrastran**: arrastra una pestaña por la barra para cambiarla de sitio. Sácala de la ventana y se abre en una ventana nueva, o suéltala en la barra de otra ventana para llevarla allí. Si la sueltas sobre un panel, sus paneles pasan a ser una columna más a ese lado (cerca del borde de arriba o de abajo, una fila). Mientras arrastras, quédate un momento sobre otra pestaña y se abre, para soltar la tuya entre sus paneles. `Esc` cancela. A pantalla completa, donde no hay «fuera», usa «Mover pestaña a una ventana nueva» en la paleta.

**La sesión vuelve al abrir**: al salir (`⌘Q`, «Salir» en el Dock o al apagar o cerrar la sesión de macOS) midterm apunta sus ventanas con su sitio y su tamaño en la pantalla, las pestañas, cómo estaban divididas (y los paneles inteligentes) y lo que se veía en cada terminal, con sus colores y sus bloques de comandos. Al volver a abrirla sale todo igual, cada terminal en su carpeta, con lo de antes encima del prompt y una línea tenue «Sesión recuperada · fecha». Lo que se ejecutaba no sigue (las shells se cierran al salir), pero las conversaciones de Claude Code abiertas se reanudan solas: midterm lee su id en `~/.claude/sessions` y lanza `claude --resume` en su panel. Cerrar la última ventana es tirarla: solo se recuerda dónde estaba, para abrir la siguiente ahí. Se guarda en `~/Library/Application Support/midterm/session/`, solo legible por tu usuario; si abres otra midterm a la vez (`cargo run`), esa ni recupera ni guarda. Se desactiva con `restore_session = false`.

**Historial con `↑`** (zsh, como en Warp): en el prompt, `↑` abre un menú pegado a él con tus últimos comandos y cuándo los ejecutaste, el más reciente abajo. Se filtra con lo que lleves escrito (`git` + `↑` muestra solo los de git) y sigue filtrando mientras escribes. `↑↓` para elegir, `↩` lo ejecuta, `⇥` (o clic) lo deja escrito para editarlo y `Esc` o `↓` desde el último lo cierra. Junta tu `~/.zsh_history` con lo ejecutado en esta sesión, aunque zsh aún no lo haya guardado, y omite los comandos que empiezan por espacio. En un comando de varias líneas, `↑` sigue subiendo de línea. Se desactiva con `history_menu = false`.

**Sugerencias mientras escribes** (zsh, como en fish): detrás del cursor sale, semitransparente, el comando más reciente de tu historial que empieza por lo que llevas escrito. `⇥` o `→` lo aceptan entero, `⌘→` también y `⌥→` palabra a palabra. Si el historial no tiene nada y estás escribiendo una ruta que solo puede ser una (`cd ~/Dev/mid` → `term/`), sugiere el resto. `⇥` solo acepta mientras ves la sugerencia: sin ella completa como siempre, y justo después de completar no sale ninguna para que el segundo `⇥` abra el menú. Lo calcula zsh sin lanzar procesos (una búsqueda en `$history` y, como mucho, leer una carpeta) y solo cuando cambia lo escrito. Si ya usas zsh-autosuggestions, midterm se aparta y pinta las suyas igual. Se desactiva con `autosuggest = false`.

**Cambios (git diff)** (`⌘E`, o clic en el chip de la rama o de los cambios del prompt): un panel a la derecha con los cambios sin confirmar del repositorio del panel activo, incluidos los ficheros sin seguimiento. Cada fichero va en su tarjeta con `+añadidas −quitadas`, resaltado de sintaxis y, dentro de cada línea, las palabras que cambian. El contexto oculto se despliega con un clic y los lockfiles o diffs enormes empiezan plegados. Se recarga solo al terminar cada comando y al volver a la ventana, y sigue al panel del terminal que tengas activo. Si arrastras su borde hasta la derecha se pliega en una pestaña vertical con el resumen de los cambios, como los paneles del terminal; un clic en ella (o `⌘E`) lo vuelve a abrir.

- `↑↓` / `j k` desplazan, `n` / `p` saltan al cambio siguiente / anterior y `]` / `[` (o `⇥`) al fichero siguiente / anterior.
- `↩` pliega el fichero, `a` pliega o despliega todos y `e` despliega todo su contexto.
- `f` lo amplía a toda la ventana (con la lista de ficheros a la izquierda) o lo vuelve a acoplar. Arrastra su borde para cambiar el ancho.
- `y` copia la ruta del fichero, `r` recarga y `Esc` cierra. `⌘⌥←` / `⌘⌥→` mueven el foco entre el terminal y el panel.
- `midterm --diff` abre la ventana con el panel ya abierto.

Solo dibuja las líneas que se ven, así que desplazarse por 200 000 líneas cuesta lo mismo que por 20, y los cambios se piden a `git` en otro hilo (unos 15 ms en un repositorio normal). No usa librerías: `git` y un resaltador propio de ~1000 líneas.

**Actividad en las pestañas**: mientras un comando trabaja, su pestaña lleva un indicador que gira (en todas, también la activa; con paneles divididos basta con que trabaje uno). Los programas a pantalla completa (vim, htop, less…) no cuentan, porque esperan a que hagas algo. Con **Claude Code** el indicador sigue lo que hace de verdad: midterm contesta a su consulta `OSC 7501` y Claude le cuenta su estado, así que gira solo mientras trabaja (no mientras espera tu mensaje) y pasa a un punto del color de acento cuando espera que apruebes un permiso o contestes una pregunta. Si termina un turno en otra pestaña, sale el punto verde (o rojo) como con los comandos, y el aviso en el Dock si ha tardado y la ventana está en segundo plano. También entiende la barra de progreso `OSC 9;4` de ConEmu y Windows Terminal.

**Título de la pestaña**: la carpeta del panel con la home abreviada (`~/Dev`), luego el comando en marcha y, si el programa pone título, ese título sin el indicador animado del principio (Claude Code pone el tema de lo que le has pedido): `~/Dev/midterm · claude · Arreglar los tests de login`. El título se omite si no añade nada (el «Claude Code» de antes del primer mensaje, o la carpeta o el comando repetidos). Si no cabe, se ve el principio y el final se desvanece en vez de cortarse con «…»; al pasar el ratón se desliza para leerlo entero.

**Logo del agente en la pestaña**: si en una pestaña corre un agente de programación, a la derecha del título (justo antes del botón de cerrar) sale su logo: Claude Code, Codex (OpenAI), Antigravity (`agy`), Gemini CLI, GitHub Copilot CLI, Cursor (`cursor-agent`), opencode, Amp, Grok, Qwen Code, Kiro, Mistral Vibe, Goose, Cline, Kimi, Junie y Kilo Code. Se detecta por el proceso que tiene el terminal, no por lo que escribiste, así que funciona con alias, `npx`, scripts que lo lanzan o sin integración con la shell. Mientras no cambia el programa en primer plano solo cuesta una llamada al sistema. Los logos monocromos toman el color del título; los de color llevan el suyo. Son los trazados SVG oficiales, que midterm rellena él mismo (con antialiasing, degradados y desenfoque), sin dependencias.

**Paneles inteligentes** (los tres botones de arriba a la derecha): un panel con todos tus agentes, otro con los servidores web que tienes en marcha y otro con tus procesos. Se ponen como un panel más de la pestaña, en una columna a la derecha (si abres varios comparten columna: agentes arriba, puertos debajo y procesos al final), así que se redimensionan, se mueven con `⌘⌥` + flechas, se pliegan y se cierran con `⌘W` como cualquier otro. El botón vuelve a cerrarlos.

- **Agentes** (`⇧⌘A`): los de todas las pestañas y ventanas, lo que te necesita primero. De Claude Code se sabe todo por `OSC 7501`: si trabaja (y desde cuándo), qué hace («Revisando src/app.rs»), sus subagentes, si espera que apruebes un permiso o contestes una pregunta, o si ha terminado su turno (bien o con error). Codex, Gemini CLI, opencode, Amp… se reconocen por su proceso y se ve si están activos o en reposo. Clic (o `↩`) en uno te lleva a su panel; `s` (o el botón ■) lo detiene con `Esc`, como si lo pulsaras allí.
- Encima de **Archivadas** aparecen los iconos de los agentes con sesión iniciada. El círculo indica el porcentaje semanal disponible. Pulsa el icono para ver el consumo y la próxima renovación en hora local. Un guion indica que la cuota semanal no está disponible. Con el foco en la barra, `Tab` recorre las cuentas y `Esc` cierra el detalle.
- **Puertos** (`⇧⌘L`): los servidores web de tu usuario con el título de su página, el framework (Vite, Next.js, Astro…), lo que ejecuta, su carpeta y la pestaña de midterm que lo lanzó (clic para ir). Avisa si escucha en todas las interfaces («visible en la red»). `↩` lo abre en el navegador de midterm, `c` copia la URL y `x` (o la papelera) lo para sin preguntar: la fila dice «Parando…» hasta que suelta el puerto y, si en 2 s no ha terminado por las buenas, se mata (`x` otra vez lo mata ya). Los puertos que no son web (bases de datos, el inspector de Node, AirPlay…) van plegados abajo (`a`). Se leen con libproc cada 3 s solo mientras se ve el panel, y a cada puerto nuevo se le pregunta una vez si habla HTTP (a los de Redis, Postgres y compañía, nunca).
- **Avisos**: cuando un agente que no estás viendo te necesita o termina, sale una tarjeta arriba a la derecha (clic o `⌘J` para ir) y el botón de agentes lleva el número de los que te esperan. Con midterm en segundo plano, el aviso es de macOS (pulsarlo te lleva al panel del agente) y, si te espera, rebota el Dock. `agent_notifications = false` quita los de macOS. `⌘J` en cualquier momento salta al agente que más te necesita.
- **Procesos** (`⇧⌘M`): tus procesos con su CPU (en % de un núcleo, como el Monitor de Actividad), su memoria (la huella física, la misma columna «Memoria»), cuánto llevan en marcha, lo que ejecutan o la app a la que pertenecen (los ayudantes de Chrome son de «Google Chrome»), su carpeta, los puertos en que escuchan, el pid y la pestaña de midterm que los lanzó (clic para ir). Arriba, la CPU de toda la máquina y la RAM usada, corta («RAM 18/36 GB», amarilla o roja si hay presión de memoria). Para buscar basta con escribir, sin abrir nada antes: busca por nombre, comando, carpeta, pid o puerto, pone primero los que se llaman así y elige el primero, así que `⏎` te lleva a su pestaña y `⌘⌫` lo para (`Esc` borra la búsqueda). Se ordenan por CPU, memoria o los más recientes (`⇥` o clic en la columna). `⌘⌫` (o la papelera) para el proceso sin preguntar, como en el panel de puertos: «Parando…» hasta que termina, a los 2 s se mata si sigue (`⌘⌫` otra vez o `⇧⌘⌫`, ya). midterm y `loginwindow` (cerraría la sesión) no se pueden parar desde aquí. Los de macOS (Finder, Spotlight…) salen más apagados. Se leen con libproc cada 2 s solo mientras se ve el panel (unos 3 ms por lectura). Los de otros usuarios (root y los demonios del sistema) no salen: macOS no deja leerlos sin privilegios y tampoco se podrían parar.
- `midterm --agents --ports --procs` abre la ventana con los paneles ya puestos.

**Navegador**: cuando un terminal arranca un servidor web (`npm run dev`, `python -m http.server`, un agente que lo lanza…), se abre solo en un panel de navegador a la derecha de su pestaña, sin quitarle el foco al terminal. Si la pestaña ya tiene uno, lo lleva allí; si es el mismo puerto (el servidor se ha reiniciado), lo recarga. Si lo cierras, ese servidor ya no se vuelve a abrir solo desde ese terminal. Es un `WKWebView`: el motor de Safari, que ya viene con macOS (0 MB en el `.app`, frente a los ~250 de Chromium). La vista y sus procesos (WebContent, GPU y red, unos 50 MB con una página sencilla) no existen hasta que se abre el primero. Para saber qué servidores aparecen solo se miran los procesos de los terminales que tienen algo en marcha, cada 2 s; sin ninguno, no se mira nada. La barra tiene atrás, adelante, recargar, la dirección (clic o `⌘L` para escribir otra: `3000` o `:3000` es `localhost:3000` y `/ruta` va al mismo servidor), abrir en tu navegador y cerrar. Con la página enfocada, los atajos con `⌘` siguen siendo de midterm salvo los de editar texto (`⌘C`, `⌘V`, `⌘X`, `⌘A`, `⌘Z`); además `⌘R` recarga, `⌘.` detiene, `⌘+` / `⌘-` / `⌘0` cambian el zoom de la página y `⌥⌘I` abre el inspector web. Los enlaces con `target="_blank"` a esta máquina se abren en el mismo panel y los de fuera, en tu navegador. `open_servers = false` lo desactiva.

**Herramientas para los agentes** (MCP): los agentes que corren en midterm pueden ver lo que tienes al lado. Pueden leer la salida de otro panel, por ejemplo los errores del `npm run dev` de la columna de al lado, y usar el navegador integrado para comprobar sus cambios sin abrir otro navegador.

No hay que configurar nada. Al abrir la app, midterm se registra como servidor MCP en los agentes que tengas instalados (Claude Code, Codex, Grok, Antigravity, Copilot CLI y opencode). Usa la orden de cada uno (`claude mcp add --scope user midterm -- …/midterm mcp`), para tu usuario y no para un proyecto, y te avisa al terminar. Lo hace una vez por agente, en segundo plano. Si luego quitas el servidor de un agente, no se vuelve a añadir; solo se repite si mueves la app. Lo hecho queda en `mcp-agents.json` y `mcp-agents.log`, en `~/Library/Application Support/midterm/`. Las sesiones que ya estaban abiertas lo ven al reiniciarlas. En otros agentes, añade un servidor MCP por stdio con `/Applications/Midterm.app/Contents/MacOS/midterm mcp`. `agent_tools = false` lo desactiva todo: midterm no abre el socket ni registra nada, y lo ya registrado deja de ofrecer herramientas.

Las herramientas son estas:

- `list_panes`: los paneles de todas las ventanas, con su carpeta, lo que ejecutan y la dirección de los navegadores.
- `read_pane`: los últimos bloques de un terminal (comando, código de salida, duración y salida; lo que sigue en marcha, con lo que lleva) o sus últimas líneas.
- `browser_navigate`: carga una dirección (o recarga) y espera a que termine. Si no hay navegador en la pestaña del agente, abre uno a su lado sin quitarte el foco.
- `browser_snapshot`: un esquema en texto de lo que se ve (encabezados, texto, enlaces, botones, campos e imágenes), o el HTML de un selector.
- `browser_screenshot`: una captura de lo que se ve de la página, en píxeles CSS.
- `browser_console`: la consola de la página: `console.*`, errores sin capturar, promesas rechazadas y recursos que no cargan.
- `browser_eval`: ejecuta JavaScript en la página (con `await`) y devuelve el resultado en JSON.

midterm escucha en un socket Unix de tu carpeta temporal, solo legible por tu usuario. Cada panel lo recibe en `MIDTERM_SOCKET`. Solo atiende a procesos que descienden de la shell de un panel, y por eso sabe desde qué panel llama cada agente. Fuera de midterm, `midterm mcp` no ofrece ninguna herramienta, así que tenerlo registrado no molesta en otros terminales.

**Vista previa de ficheros** (como Quick Peek de better-claude): pasa el ratón por una ruta que exista en la salida (`ls`, `git status`, un error del compilador, una respuesta de Claude Code…) y se subraya; al momento se abre a su lado una tarjeta con lo que hay dentro, sin quitarte el foco:

- **Código o texto**: las primeras 20 líneas, numeradas y coloreadas, sin la sangría que comparten, con el lenguaje, las líneas y el tamaño. Con `ruta:42` (o `ruta:42:7`) enseña las de alrededor y resalta la 42.
- **Imágenes, vídeos, PDF, fuentes…**: la miniatura de Quick Look. Lo que no tiene miniatura (un `.zip`, una app) muestra su icono del Finder.
- **Carpetas**: sus primeras entradas y cuántas tiene.

Las rutas relativas se buscan en la carpeta de la shell y en las que recibe el comando (tras `ls src`, `app.rs` es `src/app.rs`). Entiende `~/`, comillas, paréntesis y puntuación alrededor, `a/` y `b/` de `git diff`, rutas partidas por el ajuste de línea y, en las columnas de `ls`, nombres con espacios. Un clic en una carpeta entra en ella (escribe y ejecuta `cd carpeta` en el prompt; si hay algo en marcha, la abre en el Finder) y en un fichero lo abre con su app. En lo que estás escribiendo, el clic sigue moviendo el cursor. `⌘`+clic la muestra en el Finder y `⌘⌥`+clic la abre con su app. Se cierra al apartar el ratón, al escribir o al desplazarte; no sale en programas que usan el ratón (vim, htop…). Lo lento (leer el fichero, la miniatura) va en otro hilo y lo último que has visto queda en una caché pequeña. Se desactiva con `file_preview = false`.

**Paleta** (`⌘P`): todas las acciones más búsqueda difusa en tu historial de zsh. Elige un comando y queda escrito en el prompt, sin ejecutarse.

**Modo directo** (para vídeos y directos): actívalo en Preferencias → Directo o con «Modo directo» en la paleta (`stream_mode = true`). Hace tres cosas:

- **Tapa los secretos** con una pastilla gris, en la salida y en lo que escribes: claves con formato conocido (`sk-…` de OpenAI y Anthropic, `ghp_…` de GitHub, `AKIA…` de AWS, Stripe, Slack, Google, Hugging Face, npm…), JWT, `Bearer …`, la contraseña de una URL (`postgres://usuario:CONTRASEÑA@…`), los valores con nombre de secreto (`API_KEY=…`, `"password": "…"`, `--token …`), todos los valores de un `.env` volcado en pantalla (`cat .env`, `env`, también con los bordes de `bat` o en un diff) y el cuerpo de una clave privada (`-----BEGIN … PRIVATE KEY-----`). También en la vista previa de ficheros (un `.env` o un `id_ed25519` salen tapados), el panel de cambios, el menú de historial, la paleta, las pestañas y el panel de procesos. Prefiere tapar de más: `max_tokens: 4096` o un hash de git se ven, pero algún `token: valor` de código puede salir tapado.
- **Agranda el texto** a `stream_font_size` (18 pt por defecto) mientras dure.
- **Enseña las teclas que pulsas** abajo en el centro, como KeyCastr: los atajos como teclas (`⌘` `T`, `⌃` `C` ×2, `esc`) y lo que escribes en el prompt como texto, que se desvanece a los 1,6 s. Lo que tecleas dentro de un programa no sale (puede ser una contraseña que no se ve), y mientras un programa lee una contraseña (`sudo`, `ssh`: sin eco) no sale nada. Se apaga sin salir del modo directo con «Enseñar las teclas» en Preferencias → Directo o «Enseñar/ocultar las teclas» en la paleta (`stream_keys = false`).

**Preferencias** (`⌘,`): idioma (inglés por defecto o español, `language = "en" | "es"`), tema, fuente, tamaño, interlineado, margen, cursor (forma y parpadeo), opacidad y desenfoque del fondo, historial, sugerencias, Option como Alt, copiar al seleccionar, atenuar paneles, vista previa de ficheros y aviso al terminar. Los cambios se ven al momento y se guardan en `config.toml` tocando solo la línea de cada opción, así que tus comentarios se quedan como están. En Tema y Fuente, `↩` abre una lista con buscador: con `↑↓` pruebas cada opción en vivo, `↩` la elige y `Esc` deja la que tenías. La lista de fuentes son las monoespaciadas que tienes instaladas.

**Y además**: pestañas que se abren en el mismo directorio, paneles divididos, búsqueda en el historial, `⌘`+clic para abrir enlaces (también OSC 8), arrastrar ficheros para pegar su ruta, aviso en el Dock cuando termina un comando largo con la ventana en segundo plano, tema Geist de Vercel (claro y oscuro), y recarga de la configuración al volver a la ventana.

**Compatibilidad**: truecolor, cursiva y negrita, subrayado ondulado y de colores, CJK y emoji, ratón (vim, htop, lazygit…), pegado seguro (bracketed paste), portapapeles OSC 52, actualizaciones sincronizadas (Claude Code las usa, y también el scroll por regiones: sin `CLAUDE_CODE_FORCE_SYNC_OUTPUT`, que midterm pone en cada pestaña, solo lo hace en los terminales que conoce), XTVERSION, eventos de foco por panel (al cambiar de ventana, pestaña o panel: Claude Code sin foco anima a medio ritmo y no prepara la sugerencia del siguiente prompt), estado de Claude Code (OSC 7501) y barra de progreso (OSC 9;4), IME y teclas muertas (tildes con teclado español). Los caracteres de caja y de bloque los dibuja la propia app para que encajen sin huecos.

## Atajos

| Atajo | Acción |
|---|---|
| `⌘T` | Nueva pestaña (en el mismo directorio) |
| `⌘D` / `⌘⇧D` | Dividir a la derecha / hacia abajo |
| `⌘W` / `⌘⇧W` | Cerrar panel / pestaña |
| `⌘⌥` + flechas | Moverse entre paneles |
| `⌘]` | Panel siguiente |
| `⌃⌘` + flechas | Redimensionar el panel activo |
| `⌃⌘0` | Igualar el tamaño de los paneles |
| `⌘1`…`⌘9`, `⌃⇥`, `⌘⇧←/→` | Cambiar de pestaña |
| `⌘P` | Paleta de comandos e historial |
| `⌘E` | Panel de cambios (git diff) |
| `⇧⌘A` / `⇧⌘L` / `⇧⌘M` | Panel de agentes / de puertos / de procesos |
| `⌘J` | Ir al agente que te necesita |
| `⌘L` / `⌘R` (en el navegador) | Escribir la dirección / recargar la página |
| Clic en una ruta | Entrar en la carpeta (`cd`) o abrir el fichero |
| `⌘`+clic en una ruta | Mostrarla en el Finder (`⌘⌥`+clic: abrirla) |
| `↑` (en el prompt) | Menú de historial: `↩` ejecutar, `⇥` editar, `Esc` cerrar |
| `⇥` o `→` (con sugerencia) | Aceptarla entera (`⌥→`: palabra a palabra) |
| `⌘F`, `↩` / `⇧↩` | Buscar, coincidencia anterior / siguiente |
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

## Configuración

Lo más habitual se cambia desde Preferencias (`⌘,`). Todo está en `~/.config/midterm/config.toml` (`⌘⌥,` lo crea con los valores por defecto y lo abre):

```toml
# font_family = "Geist Mono"   # si no se indica: Geist Mono → JetBrains Mono → SF Mono → Menlo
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
autosuggest = true         # sugerencia tenue de tu historial al escribir; ⇥ o → la aceptan (en paneles nuevos)
file_preview = true        # pasar el ratón por una ruta la previsualiza; clic entra o la abre; ⌘+clic la muestra en el Finder
cursor_style = "block"     # "block" | "beam" | "underline"
cursor_blink = true        # fundido suave; fijo tras 30 s sin actividad o si el programa lo pide
notify_after_secs = 10.0   # inf = no avisar nunca
agent_notifications = true # aviso de macOS cuando un agente te necesita o termina (con midterm delante, en la ventana)
open_servers = true        # un servidor web que arranca un terminal se abre solo en el navegador de midterm
background_opacity = 1.0   # 0.3–1.0
background_blur = false    # desenfoca lo que hay detrás (con opacidad < 1)
stream_mode = false        # modo directo: tapa secretos, agranda el texto y enseña las teclas
stream_keys = true         # con el modo directo, enseña las teclas que pulsas
stream_font_size = 18.0    # tamaño del texto con el modo directo

[colors]                   # opcional, sobre el tema elegido
# background = "#000000"
# accent = "#52a9ff"
# palette = ["#2a2a2a", ...16 colores]
```

Temas incluidos: `system` (claro u oscuro según macOS, y cambia solo), `dark` y `light` (Geist), `dracula`, `nord`, `one-dark`, `tokyo-night`, `catppuccin-mocha`, `catppuccin-latte`, `gruvbox-dark` y `gruvbox-light`.

Con teclado español deja `option_as_alt = "none"`, porque Option escribe `@ # | \ [ ] { } ~`. Las combinaciones `⌥←/→/⌫` funcionan igualmente.

## Integración con la shell

En **zsh** (el shell por defecto de macOS) se activa sola. midterm arranca zsh con un `ZDOTDIR` temporal que carga tu configuración normal y añade unos hooks. Esos hooks emiten las marcas estándar OSC 133 (inicio de prompt, inicio de lo que escribes, inicio de comando y fin con código de salida). No toca tus ficheros. Con `prompt = "midterm"` (por defecto) sustituye tu `PROMPT` y `RPROMPT` por el suyo solo dentro de midterm. Cada chip va rodeado por un OSC privado (`OSC 7717;chip=<tipo>`) que midterm convierte en una marca sobre esas celdas. Con `prompt = "shell"` deja tu prompt tal cual y funciona con oh-my-zsh, p10k o starship.

En **fish**, añade esto a `~/.config/fish/config.fish`:

```fish
function __mt_prompt --on-event fish_prompt; printf '\e]133;A\a'; end
function __mt_pre --on-event fish_preexec; printf '\e]133;C;cmd=%s\a' (string replace -ra '[[:cntrl:]]' ' ' -- "$argv"); end
function __mt_post --on-event fish_postexec; printf '\e]133;D;%s\a' $status; end
```

En bash todo funciona menos los bloques.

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

## Lo que no hace (a propósito)

IA, cuentas, telemetría, ligaduras tipográficas, protocolo gráfico de kitty y pestañas nativas de macOS (cada una sería otra ventana con su propio contexto GL, es decir, más RAM).
