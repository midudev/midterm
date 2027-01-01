# Relé del control remoto

El Worker de Cloudflare sirve la web del móvil (`public/`, una PWA sin compilar) y conecta
los WebSockets mediante un Durable Object por sala. La clave viaja tras el `#` del enlace del QR.
El navegador omite el fragmento al pedir la página. La PWA lo quita de la barra de direcciones
y guarda una clave de Web Crypto no exportable en IndexedDB si el navegador lo permite. Si el almacenamiento está bloqueado, la vinculación dura en la pestaña actual y se desactivan los avisos push.

**El QR y el enlace dan control completo de las terminales.** Usa un origen HTTPS de confianza,
dedicado a la PWA. El cifrado protege los mensajes en tránsito, pero el código que sirve ese
origen se ejecuta en el móvil y tiene acceso a los datos descifrados. El relé conoce la sala,
las conexiones, su visibilidad y las suscripciones push. Evita registrar las rutas de las salas.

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
  sesión y un número de secuencia estrictamente creciente (sin modo legado).
- El relé antepone ocho bytes de identificador al enviar al equipo y los retira en el sentido
  contrario. Los frames de texto comunican presencia y avisos. Se admiten hasta ocho móviles
  por sala. Escribir requiere tener visible el panel elegido. Para aprobar o rechazar desde la
  lista, la pregunta y el detalle deben coincidir con la petición que sigue activa.
- Los avisos Web Push usan VAPID por sala y cifrado RFC 8291 (en un registro ≤ 4096 bytes).
  El contenido viaja además cifrado con la clave del QR bajo el dominio `n`, con marca de
  tiempo e identificador aleatorio que el service worker valida contra repeticiones. Si algún
  móvil está mirando, se omite el aviso. El proveedor debe estar en la lista de destinos HTTPS
  permitidos, y el relé solo crea almacenamiento persistente cuando hay un equipo en la sala.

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
`MIDTERM_REMOTE_RELAY=https://…`. Un dominio propio: `domains` en `cloudflare.config.ts`.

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
