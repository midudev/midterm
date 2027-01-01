# Windows

Midterm se ejecuta en Windows 10 a partir de la versión 1809 y en Windows 11. Funciona con PowerShell o CMD aunque no tengas instalado WSL. Hay compilaciones nativas para x64 y ARM64.

## Instalar

En [GitHub Releases](https://github.com/midudev/midterm/releases/latest), busca el nombre que corresponda a tu procesador. Puedes consultarlo en **Configuración → Sistema → Acerca de → Tipo de sistema**.

| Procesador | Instalador | Ejecutable portátil |
| --- | --- | --- |
| Intel o AMD de 64 bits | `Midterm-<versión>-windows-x64.msi` | `Midterm-<versión>-windows-x64.exe` |
| ARM64, como Snapdragon | `Midterm-<versión>-windows-arm64.msi` | `Midterm-<versión>-windows-arm64.exe` |

El MSI instala la aplicación para tu usuario en `%LOCALAPPDATA%\Programs\Midterm`, crea el acceso directo del menú Inicio y registra las notificaciones. Para actualizar, cierra Midterm y abre el MSI nuevo. Puedes desinstalarlo desde **Configuración → Aplicaciones**. La configuración y las sesiones se conservan.

El EXE incluye el runtime de Visual C++ y se puede ejecutar directamente. No registra accesos directos. Las dos variantes usan las mismas carpetas de configuración y datos.

Para actualizar desde la aplicación, Midterm necesita `gpgv.exe` de GnuPG o de Git para Windows en una ruta de instalación estándar. Comprueba la firma del manifiesto y la suma del instalador o del EXE antes de reiniciar. Si falta el verificador, abre la página de la versión para descargarla a mano.

### Comprobar la descarga

Los archivos de Windows no llevan firma Authenticode. SmartScreen puede mostrar un aviso de editor desconocido. Junto al instalador y el ejecutable están `SHA256SUMS-windows` y su firma OpenPGP, `SHA256SUMS-windows.asc`.

Para comprobar el origen de las sumas con GnuPG, guarda ambos archivos y la [clave pública](../assets/linux/midterm.asc) en la misma carpeta. Comprueba que la huella de la clave principal sea `D275 7C92 046F 49C9 C3C2 4C8A 718F 01D0 243D 776F` y que la firma sea válida.

```powershell
gpg --show-keys --fingerprint .\midterm.asc
gpg --import .\midterm.asc
gpg --verify .\SHA256SUMS-windows.asc .\SHA256SUMS-windows
```

En PowerShell, compara el hash del archivo descargado con la línea del mismo nombre. Cambia el patrón si elegiste el EXE o ARM64.

```powershell
Get-FileHash .\Midterm-*-windows-x64.msi -Algorithm SHA256
Select-String 'windows-x64.msi$' .\SHA256SUMS-windows
```

## Abrir una shell

Abre la paleta con **Ctrl+Mayús+P** y escribe `PowerShell`, `CMD`, `Git Bash` o `WSL`. Se abre otra terminal en la carpeta actual. Cada pestaña conserva su perfil al restaurar la sesión. Por defecto, Midterm busca PowerShell 7 (`pwsh.exe`) y, si falta, usa Windows PowerShell.

Para cambiar el perfil por defecto, edita `%APPDATA%\midterm\config.toml` y abre una terminal nueva. Si tienes definido `XDG_CONFIG_HOME` se respeta esa ubicación.

```toml
shell = "pwsh"
shell_integration = true
```

| Valor de `shell` | Requisito | Integración |
| --- | --- | --- |
| `pwsh` | PowerShell 7 en PATH | Bloques y carpeta actual |
| `powershell` | Windows PowerShell 5.1 | Bloques y carpeta actual |
| `cmd` | CMD de Windows | Sesión de consola |
| `git-bash` | Git para Windows | Bloques y carpeta actual |
| `wsl` | WSL con una distribución instalada | Shell predeterminada de Linux |
| `wsl:Ubuntu` | Distribución registrada con ese nombre | Shell de esa distribución |

PowerShell conserva tu perfil. Para identificar las órdenes utiliza PSReadLine. La paleta busca órdenes de una sola línea en el archivo de historial predeterminado de PSReadLine o en `~/.bash_history` para Git Bash. Al elegir una, puedes revisarla antes de ejecutarla. Git Bash usa la integración de bash. Puedes desactivar las dos con `shell_integration = false`. En CMD y WSL, Midterm conoce la carpeta de inicio y puede recibir marcas de la shell, pero no instala integración dentro de la distribución. Los agentes, puertos y herramientas MCP que dependen de procesos de Linux se detectan mejor ejecutando [Midterm para Linux en WSLg](linux.md).

También puedes elegir una shell para una sola ejecución. Estas sesiones no reemplazan la sesión guardada. Si usas el EXE portátil, cambia la ruta de la primera línea.

```powershell
$midterm = "$env:LOCALAPPDATA\Programs\Midterm\midterm.exe"
& $midterm --shell cmd --cwd "$env:USERPROFILE"
& $midterm --shell git-bash
& $midterm --shell wsl:Ubuntu
```

## Atajos, fuentes y gráficos

| Acción | Teclas |
| --- | --- |
| Paleta de comandos | Ctrl+Mayús+P |
| Nueva terminal | Ctrl+Mayús+D |
| Dividir a la derecha | Ctrl+Alt+D |
| Dividir abajo | Ctrl+Mayús+Alt+D |
| Copiar y pegar | Ctrl+Mayús+C y Ctrl+Mayús+V |
| Pantalla completa | F11 |

Los atajos siguen las [equivalencias de Linux](linux.md#atajos). Ctrl+C sigue llegando al programa que se ejecuta en la terminal.

Midterm busca un adaptador Direct3D 12 y usa el renderizador por CPU si no lo encuentra o si se pierde el dispositivo. Para diagnosticar un problema gráfico en PowerShell, define `$env:MIDTERM_RENDER = 'cpu'` antes de abrir Midterm. Para volver a la selección automática, ejecuta `Remove-Item Env:MIDTERM_RENDER`. El modo `warp` fuerza Direct3D 12 por software para pruebas.

DirectWrite carga las fuentes del sistema. Se prueba Cascadia Mono y después Consolas, Lucida Console y Courier New. Si faltan, se busca otra fuente monoespaciada instalada. La interfaz prefiere Segoe UI. Los enlaces se abren en el navegador predeterminado. El navegador integrado WebKit, el dictado y el desenfoque de fondo son exclusivos de macOS.

Los datos de sesión están en `%LOCALAPPDATA%\midterm`. La clave de vinculación del móvil se protege con DPAPI para el usuario actual. El servidor MCP está activo por defecto. Puedes desactivar **Herramientas MCP** en Preferencias. El servidor local utiliza una tubería con nombre que solo acepta clientes locales del mismo usuario. Las herramientas de paneles están disponibles en Windows.

## Compilar y probar

Usa Rust estable 1.90 o posterior para MSVC, las herramientas de compilación de Visual Studio con C++ para la arquitectura elegida y el SDK de Windows. Ejecuta en la raíz del proyecto con PowerShell.

```powershell
cargo test --workspace --locked --no-fail-fast
cargo run --locked -- --shell powershell
.\scripts\package-windows.ps1 -Arch x64 -Step Build
.\scripts\test-windows.ps1 -Arch x64
```

Para ARM64 sustituye `x64` por `arm64` en una máquina ARM64. La fase `Build` integra el icono, la versión y el manifiesto de DPI y compila con el perfil `production`. Para crear el MSI ejecuta `.\scripts\package-windows.ps1 -Arch x64 -Step Installer`: usa el WiX 3.14 instalado (variable `WIX`) o lo descarga en `target\package-tools`. Los archivos quedan en `target\dist`.

[Windows checks](../.github/workflows/windows-checks.yml) ejecuta la suite en Windows x64 y ARM64. A la vez, en otras máquinas, prepara y prueba el EXE y el MSI sin optimizar (`-CargoProfile dev`). Los del perfil `production`, que son los que se distribuyen, pasan por lo mismo en [Packages](../.github/workflows/packages.yml) antes de crear la etiqueta de cada release. ConPTY arranca shells reales. WARP permite comprobar los píxeles de los dos shaders, el atlas de glifos y los cambios de tamaño en máquinas sin GPU física. En x64 se importa una distribución efímera de Alpine en WSL 1 y WSL 2, se ejecuta una orden en cada una y se eliminan al terminar. La prueba del EXE abre PowerShell y CMD con perfiles temporales. En Actions también abre Git Bash y comprueba `list_panes` y `read_pane` desde la propia terminal. La del MSI verifica instalación, versión, hash, acceso directo y desinstalación en cada arquitectura. Una ejecución manual de Packages deja los archivos en Actions. Las etiquetas `vX.Y.Z` los adjuntan al borrador de GitHub con las sumas firmadas ([Release](../.github/workflows/release.yml)).
