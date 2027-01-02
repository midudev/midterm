# Relé del control remoto

El Worker de Cloudflare sirve la web del móvil (`public/`, una PWA sin compilar) y conecta
los WebSockets mediante un Durable Object por sala. La clave viaja tras el `#` del enlace del QR.
El navegador omite el fragmento al pedir la página. La PWA lo quita de la barra de direcciones
y guarda una clave de Web Crypto no exportable en IndexedDB si el navegador lo permite. Si el almacenamiento está bloqueado, la vinculación dura en la pestaña actual y se desactivan los avisos push.

**El QR y el enlace dan control completo de las terminales.** Usa un origen HTTPS de confianza,
dedicado a la PWA. El cifrado protege los mensajes en tránsito, pero el código que sirve ese
origen se ejecuta en el móvil y tiene acceso a los datos descifrados. El relé conoce la sala,
las conexiones con su IP, su visibilidad y las suscripciones push. La IP solo se usa para los
límites y no se guarda. Evita registrar las rutas de las salas.

```
Equipo (midterm) ──wss──▶ Worker /ws/<sala> ──▶ Durable Object «Room» ◀──wss── móvil (PWA)
```

## Protocolo

- La sala son los primeros 16 bytes de `SHA-256("midterm-remote/room" ‖ clave)` en base64url.
  El identificador de sala permite enrutar mensajes. Midterm exige un saludo cifrado antes
  de considerar conectado el teléfono.
- Los mensajes usan AES-256-GCM, `[nonce de 12 bytes][cifrado+etiqueta]`, con el dominio
  (`h` del equipo al móvil, `p` del móvil al equipo y `n` para avisos push) como dato asociado.
  El equipo filtra mensajes repetidos y marcas de tiempo que difieran más de dos minutos de su reloj.
- La web incluye el identificador de conexión en el saludo. El equipo devuelve el valor
  aleatorio del saludo y un identificador de sesión nuevo. Cada extremo exige siempre la
  sesión y numera sus mensajes uno a uno: si falta un número, el relé (o la red) se ha quedado con
  algo y esa sesión se acaba. La web lo anuncia con `strict` en el saludo; al faltarle uno, el equipo
  contesta `resync` y deja de obedecer hasta que el móvil se conecta otra vez. Con una web de antes,
  que podía saltarse números, el equipo solo exige que crezcan.
- Si el saludo llega con más de dos minutos de diferencia, el equipo contesta `clock` con su hora,
  cifrada y atada a ese saludo, y no abre sesión. La web corrige la suya, sin tocar el reloj del
  móvil, y saluda otra vez. Con un Midterm de antes, que calla, la web avisa a los diez segundos.
- Una sala tiene un solo equipo. Al conectarse otro, el relé cierra al anterior con 4001, y ese no
  vuelve hasta que alguien abre la tarjeta del móvil. Las copias de Midterm de un mismo usuario no
  llegan a eso: se turnan con `remote.lock`, junto a `remote.json`.
- El relé antepone ocho bytes de identificador al enviar al equipo y los retira en el sentido
  contrario. Los frames de texto comunican presencia y avisos. Se admiten hasta ocho móviles
  por sala. Escribir requiere tener visible el panel elegido. Para aprobar o rechazar desde la
  lista, la pregunta y el detalle deben coincidir con la petición que sigue activa.
- La web manda con cada mensaje si se escribió para un agente (`agent`). Si el agente ya no está, el
  equipo lo devuelve en vez de dejar que la shell lo ejecute como una orden.
- Los avisos Web Push usan VAPID por sala y cifrado RFC 8291 (en un registro ≤ 4096 bytes).
  El contenido viaja además cifrado con la clave del QR bajo el dominio `n`, con marca de
  tiempo e identificador aleatorio que el service worker valida contra repeticiones. Los de Midterm
  0.2.0, con el dominio `h` y sin hora, valen hasta que llega el primero de los nuevos. Si algún
  móvil está mirando, se omite el aviso. El proveedor debe estar en la lista de destinos HTTPS
  permitidos, y la sala no guarda nada hasta que un móvil activa los avisos.

## Límites

Cualquiera puede abrir una sala: el relé no sabe quién es nadie. Todo lo que cuesta dinero tiene un
tope, holgado para un uso normal. Las cifras están en `src/policy.js`, `cloudflare.config.ts` y
`wrangler.jsonc`.

| Qué | Tope | Por qué ese |
| --- | --- | --- |
| Conexiones por IP | 60 por minuto | Ocho móviles que vuelven de segundo plano varias veces por minuto. Se comprueba antes de despertar la sala. |
| Tráfico por IP | 30 000 por minuto | Tres móviles con un panel que no para gastan unos 3600. Cuenta uno por mensaje y otro por cada 32 KB. |
| Mensajes por sala | 6 millones al día | Tres móviles a 20 imágenes por segundo las 24 horas son 5,2 millones. Son 300 000 peticiones: unos céntimos. |
| Bytes por sala | 64 GB al día | Esas mismas imágenes, a 12 KB cada una. |
| Cambios en los avisos por sala | 40 al día | Un móvil hace uno al activarlos y otro al quitarlos. Repetir la misma suscripción no escribe nada. |
| Ráfagas por conexión | 120 mensajes por segundo el móvil, 512 el equipo | Como hasta ahora. |

- Los dos primeros usan el [límite de peticiones](https://developers.cloudflare.com/workers/runtime-apis/bindings/rate-limit/)
  de Workers. Cada centro de datos lleva su cuenta y es aproximada. En IPv6 cuenta la red /64. Sin los
  bindings (`CONNECTS` y `TRAFFIC`), el relé funciona igual, sin esos dos topes.
- Los de la sala se cuentan en memoria y en los datos de cada WebSocket, que sobreviven a la
  hibernación. Solo se escribe una fila cada 50 000 mensajes. El día acaba a las 00:00 UTC.
- Al pasar un tope la conexión se cierra con 1008, o no se abre (429). Midterm y la web reintentan cada
  vez más despacio.
- Lo guardado se borra al revocar el acceso o tras un mes sin que entre nadie. Si ese día se ha
  gastado mucho, tras revocar queda la cuenta del día, sin datos de los móviles.

## Revocar el acceso

Pulsa **Revocar acceso** junto al icono del móvil en la barra superior o busca **Revocar acceso
móvil** en la paleta. El botón sigue disponible aunque no haya conexiones. Desconecta a todos los
móviles, borra la clave del QR y apaga el control remoto. El contador incluye las conexiones
autenticadas en segundo plano. La tarjeta oculta el QR al conectarse un móvil y permite volver
a enseñarlo con **Mostrar QR**.

**Código nuevo** invalida el enlace para todos los móviles y mantiene el control activo con una
clave nueva. Ambas opciones descartan los mensajes del móvil pendientes de la cola del agente.
La desvinculación en el móvil solo borra el acceso de ese navegador. En macOS y Linux mantén `remote.json` privado (0600). Windows guarda `remote.dat` protegido con DPAPI.

## Desplegar

```sh
cd remote
bun install --frozen-lockfile
cf auth login           # una vez
cf deploy               # o bun run deploy
```

Queda en `https://midterm-remote.<tu-subdominio>.workers.dev`. Entra en el plan gratuito
(Durable Objects con SQLite y conexiones que hibernan: sin mensajes, no gasta). Si no es la URL de
`DEFAULT_RELAY` en `src/remote.rs`, ponla ahí o arranca midterm con
`MIDTERM_REMOTE_RELAY=https://…`.

El plan gratuito da 100 000 peticiones al día para toda la cuenta, que son dos millones de
mensajes. Si lo usas, baja `DAY_LIMITS.messages` para que una sola sala no lo agote.

Despliega el relé antes de publicar una versión nueva de Midterm. La web nueva entiende a las
versiones anteriores, pero los avisos de las nuevas solo los abre un service worker reciente: el
móvil lo actualiza al abrir la web.

### Si el relé es público

Los topes de arriba frenan a una IP o a una sala, no a quien tenga muchas de las dos. En el plan de
pago, añade:

- **Un tope de gasto.** En el panel de Cloudflare, **Billing › Spend limits**: uno para Workers y otro
  para Durable Objects, con «Block usage» y un aviso por correo. Vale para toda la cuenta y corta con
  algo de retraso ([documentación](https://developers.cloudflare.com/billing/manage/spend-management/)).
- **Un dominio propio**: `domains` en `cloudflare.config.ts`. El límite de conexiones se comprueba
  dentro del Worker, así que una petición rechazada también cuenta. Con una zona tuya delante, una
  regla de límite de peticiones para `/ws/*` la para antes.

Al cambiar de dominio, cada móvil tiene que vincularse de nuevo: la clave se guarda por origen. Deja
`workersDev: true` mientras queden versiones de midterm con la URL anterior en `DEFAULT_RELAY`.

## Desarrollar sin desplegar

```sh
bun remote/dev.js                                    # relé local en :8787 (sin push)
MIDTERM_REMOTE_RELAY=http://127.0.0.1:8787 midterm
```

Abre el enlace en un navegador del mismo equipo. El servidor de desarrollo solo escucha en
la interfaz local. Para probar con otro dispositivo usa un relé HTTPS de confianza.

Desde la raíz, ejecuta `cargo test --profile dev-fast remote`. En el directorio `remote/`, usa
`bun test` y `cf build`. Para probar el Worker y el Durable Object sin publicar usa `cf dev`.

## Ficheros

- `src/index.js`: Worker y Durable Object `Room`. Las reglas comunes con Bun están en `src/policy.js`.
- `src/push.js`: VAPID (ES256) y cifrado `aes128gcm` de Web Push.
- `dev.js`: el mismo relé con Bun, para probar en local.
- `public/`: la web del móvil (`app.js`, `session.js`, `style.css`, `crypto.js`, `sw.js`, manifiesto e iconos).
- En midterm: `src/remote.rs` (hilo de red, cliente WebSocket y cifrado en `src/remote/link.rs`,
  sesiones en `src/remote/peers.rs`, espejo de la pantalla en `src/remote/screen.rs`) y `src/app/remoteglue.rs` (tarjeta del QR,
  mensajes del móvil, avisos).
