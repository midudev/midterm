# Relé del control remoto

Lo que une midterm con el móvil: un Worker de Cloudflare con un Durable Object por sala y la web
del móvil (`public/`, una PWA sin compilar). El relé solo reenvía bytes cifrados: la clave va en el
`#` del enlace que enseña el QR, y el `#` nunca sale del navegador.

```
Mac (midterm) ──wss──▶ Worker /ws/<sala> ──▶ Durable Object «Room» ◀──wss── móvil (PWA)
```

- **Sala**: `b64url(SHA-256("midterm-remote/room" ‖ clave))[..16]`. Sin la clave no se puede ni
  adivinar ni leer.
- **Mensajes**: AES-256-GCM, `[nonce 12][cifrado+tag]`, con la dirección (`h` Mac→móvil, `p`
  móvil→Mac) como datos asociados. Cada mensaje del móvil lleva hora y un id: el Mac descarta los
  de más de 2 min y los repetidos.
- **Sobre**: del Mac al relé, `[id del móvil, 8 bytes, o "********" para todos][cifrado]`; del relé
  al Mac, `[id del móvil][cifrado]`. Los frames de texto son del relé (`hello`, `phones`, `vis`,
  `sub`, `push`…).
- **Avisos push**: Web Push con VAPID (claves por sala, guardadas en el Durable Object) y cifrado
  RFC 8291. El contenido va además cifrado con la clave de la sala: lo descifra el service worker
  del móvil. Si algún móvil tiene la web delante, no se manda.

## Desplegar

```sh
cd remote
pnpm install
cf auth login           # una vez
cf deploy               # o pnpm run deploy
```

Queda en `https://midterm-remote.<tu-subdominio>.workers.dev`. Entra en el plan gratuito
(Durable Objects con SQLite y conexiones que hibernan: sin mensajes, no gasta). Si no es la URL de
`DEFAULT_RELAY` en `src/remote.rs`, ponla ahí o arranca midterm con
`MIDTERM_REMOTE_RELAY=https://…`. Un dominio propio: `domains` en `cloudflare.config.ts`.

## Desarrollar sin desplegar

```sh
bun remote/dev.js                                    # relé local en :8787 (sin push)
MIDTERM_REMOTE_RELAY=http://<ip-del-mac>:8787 midterm
```

Abre el enlace de la tarjeta en el móvil (misma wifi). Sin HTTPS el navegador no deja instalar la
PWA ni recibir avisos; para eso, despliega o usa un túnel.

## Ficheros

- `src/index.js`: Worker y Durable Object `Room`.
- `src/push.js`: VAPID (ES256) y cifrado `aes128gcm` de Web Push.
- `dev.js`: el mismo relé con Bun, para probar en local.
- `public/`: la web del móvil (`app.js`, `style.css`, `crypto.js`, `sw.js`, manifiesto e iconos).
- En midterm: `src/remote.rs` (hilo de red, cliente WebSocket y cifrado en `src/remote/link.rs`,
  espejo de la pantalla en `src/remote/screen.rs`) y `src/app/remoteglue.rs` (tarjeta del QR,
  mensajes del móvil, avisos).
