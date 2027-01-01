# Abre una shell real de WSL 1 y 2 por ConPTY. Crea y borra las distribuciones, así que solo se
# ejecuta en una máquina desechable de Actions.
#
# wsl.exe se queda a veces esperando a su servicio, y ni el límite del paso lo corta: sus procesos
# heredan la salida del runner. Por eso cada orden lleva su propio plazo y escribe en un fichero, y
# si se pasa se reinicia el servicio y se repite una vez.
#
# Con -Prepare solo crea las distribuciones, a la vez que se compilan las pruebas.
param([switch]$Prepare)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Set-Location "$PSScriptRoot/.."
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'WSL tests need a fresh GitHub-hosted runner'
}
$env:WSL_UTF8 = '1'
$root = Join-Path $env:RUNNER_TEMP "MidtermCI-$env:GITHUB_RUN_ID"
$image = 'https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-minirootfs-3.25.1-x86_64.tar.gz'

class TimedOut : Exception { TimedOut([string]$m) : base($m) {} }

# Con ShellExecute el proceso no hereda los canales del runner.
function Invoke-Limited([string]$Name, [int]$Seconds, [string]$Command) {
    $out = "$root-out.txt"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process $env:ComSpec -ArgumentList "/d /s /c ""$Command > ""$out"" 2>&1""" -WindowStyle Hidden -PassThru
    $null = $p.Handle
    $done = $p.WaitForExit($Seconds * 1000)
    if (!$done) { taskkill.exe /T /F /PID $p.Id | Out-Null }
    $text = if (Test-Path $out) { Get-Content -Raw -ErrorAction SilentlyContinue $out } else { '' }
    Write-Host ("{0,-22} {1,5:n1} s" -f $Name, $timer.Elapsed.TotalSeconds)
    if (!$done) { Write-Host $text; throw [TimedOut]::new("$Name timed out after $Seconds s") }
    if ($p.ExitCode) { Write-Host $text; throw "$Name failed with $($p.ExitCode)" }
}

function Reset-Wsl {
    Get-Process wsl, wslhost, wslrelay, wslservice, msrdc -ErrorAction SilentlyContinue |
        Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep 1
}

function Import-Distribution([int]$Version) {
    $name = "MidtermCI-$Version"
    Invoke-Limited "WSL $Version import" 40 "wsl.exe --import $name ""$root-$Version"" ""$root.tar.gz"" --version $Version"
}

function Remove-Distribution([int]$Version) {
    try { Invoke-Limited "WSL $Version unregister" 20 "wsl.exe --unregister MidtermCI-$Version" } catch { Write-Host "::notice::$_" }
    Remove-Item "$root-$Version" -Recurse -Force -ErrorAction SilentlyContinue
}

function Test-Terminal([int]$Version) {
    $env:MIDTERM_TEST_WSL_DISTRO = "MidtermCI-$Version"
    Invoke-Limited "WSL $Version terminal" 60 'cargo test --locked --bin midterm pane::windows::tests::wsl_conpty -- --exact --ignored'
}

if ($Prepare) {
    Invoke-WebRequest $image -OutFile "$root.tar.gz" -ConnectionTimeoutSeconds 15 -OperationTimeoutSeconds 30 -MaximumRetryCount 3
    if ((Get-FileHash "$root.tar.gz").Hash -ne 'b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53') {
        throw 'Unexpected Alpine image digest'
    }
    foreach ($version in 1, 2) {
        try { Import-Distribution $version } catch [TimedOut] { Write-Host "::warning::$_"; Reset-Wsl; Remove-Distribution $version }
    }
    # La máquina virtual de WSL 2 tarda 5 s en arrancar. Se queda encendida para la prueba.
    Start-Process wsl.exe -ArgumentList '-d MidtermCI-2 -e sleep 600' -WindowStyle Hidden
    exit
}
foreach ($version in 1, 2) {
    try {
        if (!(Test-Path "$root-$version")) { Import-Distribution $version }
        Test-Terminal $version
    } catch [TimedOut] {
        Write-Host "::warning::$_ Trying once more with a new distribution."
        Get-Process wsl*, vm* -ErrorAction SilentlyContinue | Format-Table Id, ProcessName, StartTime | Out-Host
        Reset-Wsl
        Remove-Distribution $version
        Import-Distribution $version
        Test-Terminal $version
    } finally { Remove-Distribution $version }
}
