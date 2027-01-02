# Reporting a security issue

Open a [private vulnerability report](https://github.com/midudev/midterm/security/advisories/new) on GitHub. If you cannot use it, email [the Midterm maintainer](mailto:miduga@gmail.com) with **Midterm security** in the subject. English and Spanish are both welcome. Please keep security reports out of public issues and pull requests while the issue is being investigated.

Include the Midterm version (`midterm --version`), operating system, CPU architecture, installation method, what you expected and a minimal way to reproduce the problem using disposable data.

Keep pairing links and QR codes, shell history, private keys, tokens and agent logs out of the report. Remove personal data from screenshots and terminal output. Stream mode only masks patterns it recognizes.

## What Midterm can access

- Session restoration can save terminal output locally. Use `restore_session = false` to turn it off.
- To show sidebar quotas, Midterm can run configured agent CLIs and contact their providers using your existing sessions. Set `agent_quotas = false` to stop these checks and hide the accounts. Local usage statistics are separate.
- Agent tools can give agents access to other panes and, on macOS, the built-in browser. Set `agent_tools = false` to disable access. Background updates of installed agents have a separate `update_agents` setting. Both options are on by default. You can disable them independently in Preferences.
- The built-in browser on macOS keeps cookies and logins between sessions. A page or file can contain text written to mislead an agent, and an agent with access to the browser can act on any site where you are signed in. Avoid signing in to sensitive accounts there, turn on **Isolated browser** in Preferences so it does not use saved logins, or turn agent tools off.
- Voice dictation on macOS uses Apple's speech recognition. It runs on your Mac when the language supports it. Otherwise Apple receives the audio.
- Remote control is off until you turn it on. A paired phone can send input to your sessions. Treat the pairing link like a password. If you shared it accidentally, revoke access from Midterm on the computer.
- By default, remote control uses a relay run by the Midterm maintainer on Cloudflare. It cannot read the encrypted messages, but it sees IP addresses, room identifiers, connection times, message sizes and push subscriptions. It also serves the phone web app, which handles the key, so a compromised relay could serve a modified app. To avoid depending on it, [deploy your own](remote/README.md) and set `MIDTERM_REMOTE_RELAY`.
- Midterm runs `git` in the folders you open to show the branch and the changes. It ignores hooks, filters and helper programs defined by the repository.
- Midterm checks GitHub for new releases. Use `check_updates = false` to disable automatic checks.

## Verifying downloads

macOS releases use Developer ID signing and notarization. Windows and Linux releases use signed SHA-256 manifests. The Windows MSI and EXE do not currently have Authenticode signatures.

The [package signing key](assets/linux/midterm.asc) has fingerprint `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F`. Check the fingerprint before trusting the key. Verify the signature on the manifest and compare the hash of the exact file you downloaded. See the [Windows](docs/manual.en.md#windows) and [Linux](docs/manual.en.md#linux) instructions.

## Informar de un problema de seguridad

Abre un [aviso privado de vulnerabilidad](https://github.com/midudev/midterm/security/advisories/new) en GitHub. Si no puedes usarlo, escribe al [responsable de Midterm](mailto:miduga@gmail.com) con el asunto **Midterm seguridad**. Indica la versión, el sistema, la arquitectura, cómo lo instalaste y cómo reproducir el problema con datos de prueba. Evita publicar los detalles en una incidencia o un PR mientras se investiga.

Excluye enlaces de vinculación, códigos QR, claves, tokens, historiales y registros de agentes. Revisa las capturas antes de enviarlas. Si se ha compartido un enlace de vinculación, revoca el acceso desde el ordenador.

Por defecto, los agentes instalados se actualizan en segundo plano y las herramientas MCP permiten leer otros paneles y controlar el navegador integrado en macOS. Puedes desactivar cada función por separado en Preferencias, con **Agentes al día** y **Herramientas MCP**.

Para mostrar la cuota disponible, Midterm puede ejecutar los agentes configurados y consultar a sus proveedores con tus sesiones existentes. Desactiva **Cuotas de los agentes** (`agent_quotas = false`) para detener esas consultas y ocultar las cuentas. Las estadísticas locales son independientes.

El navegador integrado de macOS conserva las cookies y las sesiones iniciadas. Una página o un fichero pueden llevar texto escrito para engañar a un agente, y un agente con acceso al navegador puede actuar en los sitios donde has entrado. Evita iniciar sesión ahí en cuentas delicadas, activa **Navegador aislado** en Preferencias para que no use las sesiones guardadas o desactiva las herramientas MCP.

El dictado de macOS usa el reconocimiento de voz de Apple. Funciona en tu Mac si el idioma lo permite. Si no, Apple recibe el audio.

El control remoto está apagado hasta que lo enciendes. Por defecto usa un relé que mantiene en Cloudflare el responsable de Midterm. No puede leer los mensajes cifrados, pero ve las direcciones IP, los identificadores de sala, las horas de conexión, el tamaño de los mensajes y las suscripciones push. También sirve la web del móvil, que maneja la clave, así que un relé comprometido podría servir una web modificada. Para no depender de él, [despliega el tuyo](remote/README.md) y define `MIDTERM_REMOTE_RELAY`.

Midterm ejecuta `git` en las carpetas que abres para mostrar la rama y los cambios. Ignora los hooks, los filtros y los programas auxiliares que defina el repositorio.

Consulta las instrucciones para verificar las descargas de [Windows](docs/windows.md#comprobar-la-descarga) y [Linux](docs/linux.md#instalarlo).
