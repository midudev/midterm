# Windows PowerShell 5.1 o PowerShell 7. Build usa el SDK de Windows y Rust MSVC
# nativos. Installer usa WiX 3.14 y también se puede ejecutar en x64 para ARM64.
[CmdletBinding()]
param(
    [ValidateSet('x64', 'arm64')][string]$Arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant(),
    [ValidateSet('Build', 'Installer', 'All')][string]$Step = 'All',
    # Lo que se distribuye va en production. Con dev, el mismo ejecutable sin optimizar.
    [ValidateSet('production', 'dev')][string]$CargoProfile = 'production'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Set-Location "$PSScriptRoot/.."
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if ($version -notmatch '^(\d+\.\d+\.\d+)(?:-[0-9A-Za-z.]+)?$') { throw "Invalid version $version" }
$numeric = $Matches[1]
$dist = (New-Item -ItemType Directory -Force target/dist).FullName
$temp = (New-Item -ItemType Directory -Force "target/win-$Arch").FullName
$base = "$dist/Midterm-$version-windows-$Arch"

function Confirm-Architecture([string]$Path) {
    $file = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        $file.BaseStream.Position = 0x3c
        $file.BaseStream.Position = $file.ReadUInt32()
        if ($file.ReadUInt32() -ne 0x4550) { throw "Invalid PE header in $Path" }
        $machine = $file.ReadUInt16()
        $expected = if ($Arch -eq 'arm64') { 0xaa64 } else { 0x8664 }
        if ($machine -ne $expected) { throw "Expected $Arch, got PE machine $machine" }
        $file.BaseStream.Position += 18 + 68
        if ($file.ReadUInt16() -ne 2) { throw 'Expected a Windows GUI application' }
    } finally { $file.Dispose() }
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($Path)
    if ($info.ProductVersion -ne $version) { throw "Unexpected version $($info.ProductVersion)" }
    Write-Host "Verified Midterm $version ($Arch), $((Get-Item $Path).Length) bytes"
}

if ($Step -ne 'Installer') {
    # RC está en el SDK de Visual Studio, sin depender de un Developer PowerShell.
    $sdk = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
    $rc = Get-ChildItem "$sdk/bin/10.*/$Arch/rc.exe" | Sort-Object FullName -Descending | Select-Object -First 1
    if (!$rc) { $rc = Get-ChildItem "$sdk/bin/10.*/x64/rc.exe" | Sort-Object FullName -Descending | Select-Object -First 1 }
    if (!$rc) { throw 'Windows SDK resource compiler not found' }
    $definitions = "#define VERSION_STRING ""$version""", "#define FILE_VERSION $($numeric.Replace('.', ',')),0"
    $definitions + (Get-Content assets/windows/midterm.rc) | Set-Content -Encoding ascii "$temp/midterm.rc"
    & $rc.FullName /nologo /fo "$temp/midterm.res" "$temp/midterm.rc"
    if ($LASTEXITCODE) { throw 'Resource compiler failed' }

    # El ejecutable portátil incluye el CRT. Se conservan las opciones de .cargo/config.toml.
    $oldFlags = $env:RUSTFLAGS
    try {
        $env:RUSTFLAGS = '-C llvm-args=-inline-threshold=100 -C target-feature=+crt-static'
        # Con lld, la optimización final de lo que no ha cambiado sale de target/lto-cache (ver packages.yml).
        $link = @()
        if ($CargoProfile -eq 'production') {
            $env:RUSTFLAGS += ' -C linker-plugin-lto'
            $link = '-C', 'linker=rust-lld', '-C', 'link-arg=/lldltocache:target/lto-cache', '-C', 'link-arg=/lldltocachepolicy:cache_size_bytes=150m',
                '-C', 'link-arg=/opt:lldlto=3', '-C', 'link-arg=/opt:lldltocgo=3', '-C', 'link-arg=/mllvm:-inline-threshold=100'
        }
        $target = if ($Arch -eq 'arm64') { 'aarch64-pc-windows-msvc' } else { 'x86_64-pc-windows-msvc' }
        cargo rustc --target $target --profile $CargoProfile --locked --bin midterm -- -C "link-arg=$temp/midterm.res" -C 'link-arg=/MANIFEST:NO' -C 'link-arg=/DEPENDENTLOADFLAG:0x800' @link
        if ($LASTEXITCODE) { throw 'MSVC build failed' }
    } finally { $env:RUSTFLAGS = $oldFlags }
    $folder = if ($CargoProfile -eq 'dev') { 'debug' } else { $CargoProfile }
    Copy-Item "target/$target/$folder/midterm.exe" "$base.exe" -Force
}
Confirm-Architecture "$base.exe"

if ($Step -ne 'Build') {
    # Las imágenes ARM64 de Actions no traen WiX. Son los mismos ficheros que en la de x64.
    $wix = if ($env:WIX) { "$env:WIX/bin" } else { 'target/package-tools/wix-3.14.1' }
    if (!(Test-Path "$wix/candle.exe")) {
        $zip = "$temp/wix.zip"
        Invoke-WebRequest 'https://github.com/wixtoolset/wix3/releases/download/wix3141rtm/wix314-binaries.zip' -OutFile $zip -TimeoutSec 60
        if ((Get-FileHash $zip).Hash -ne '6ac824e1642d6f7277d0ed7ea09411a508f6116ba6fae0aa5f2c7daa2ff43d31') { throw 'Unexpected WiX digest' }
        Expand-Archive $zip $wix -Force
    }
    $candle = (Get-Item "$wix/candle.exe").FullName
    $light = Join-Path (Split-Path $candle) 'light.exe'
    $license = (Get-Content LICENSE -Raw).Replace('\','\\').Replace('{','\{').Replace('}','\}') -replace '\r?\n', '\par '
    "{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\f0\fs18 $license}" | Set-Content -Encoding ascii "$temp/license.rtf"
    $compression = if ($CargoProfile -eq 'dev') { 'none' } else { 'high' }
    & $candle -nologo -arch $Arch "-dVersion=$numeric" "-dLicense=$temp/license.rtf" "-dExe=$base.exe" "-dCompression=$compression" -out "$temp/midterm.wixobj" assets/windows/midterm.wxs
    if ($LASTEXITCODE) { throw 'WiX compiler failed' }
    # Las reglas de Windows Installer (ICE) se comprueban en cada cambio, en x64 y con dev: el .wxs
    # es siempre el mismo.
    $checks = @(if ($Arch -eq 'arm64' -or $CargoProfile -ne 'dev') { '-sval' })
    & $light @checks -nologo -ext WixUIExtension -cultures:en-us -spdb -out "$base.msi" "$temp/midterm.wixobj"
    if ($LASTEXITCODE) { throw 'WiX linker failed' }
    Get-FileHash "$base.exe", "$base.msi" -Algorithm SHA256
}
