# Las pruebas de interfaz se ejecutan en el binario de producción con otro perfil.
# La prueba del MSI solo se permite en una máquina desechable de Actions.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('x64','arm64')][string]$Arch,
    [switch]$Installer
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Set-Location "$PSScriptRoot/.."
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$base = "$PWD\target\dist\Midterm-$version-windows-$Arch"
$actual = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
if ($actual -ne $Arch) { throw "Expected $Arch, running on $actual" }

function Test-Version([string]$Exe) {
    $psi = [Diagnostics.ProcessStartInfo]::new($Exe, '--version')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $p = [Diagnostics.Process]::Start($psi)
    try {
        if (!$p.WaitForExit(10000)) { $p.Kill(); throw '--version timed out' }
        $out = $p.StandardOutput.ReadToEnd().Trim()
        if ($p.ExitCode -ne 0 -or $out -ne "midterm $version") { throw "Version check failed: $out ($($p.ExitCode))" }
        Write-Host "$out ($Arch)"
    } finally { $p.Dispose() }
}

function Test-Window([string]$Mode, [string]$Shell) {
    $root = Join-Path ([IO.Path]::GetTempPath()) "Midterm test $([guid]::NewGuid())"
    $conf = New-Item -ItemType Directory -Force "$root\midterm"
    $mcp = $Shell -eq 'git-bash'
    $tools = if ($mcp) { 'true' } else { 'false' }
    @("agent_tools = $tools", 'update_agents = false', 'restore_session = false', 'animations = false') |
        Set-Content -Encoding ascii "$conf\config.toml"
    $shot = "$root\screen.ppm"
    $psi = [Diagnostics.ProcessStartInfo]::new("$base.exe", "--shell $Shell --cwd ""$root""")
    $psi.UseShellExecute = $false
    $psi.RedirectStandardError = $true
    foreach ($name in @('APPDATA','LOCALAPPDATA','XDG_CONFIG_HOME','USERPROFILE','HOME')) {
        $psi.EnvironmentVariables[$name] = $root
    }
    if ($mcp) {
        # Un cliente real de la app desde la shell de ConPTY, en un HOME desechable.
        $psi.EnvironmentVariables['MIDTERM_TEST_EXE'] = "$base.exe"
        $profileText = @'
bridge="$(cygpath -u "$MIDTERM_TEST_EXE")"
printf 'midterm-bridge-42\n'
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_panes","arguments":{}}}' |
  "$bridge" mcp > panes.tmp
mv panes.tmp panes.json
for i in {1..300}; do
  test -s request.json && break
  sleep 0.1
done
"$bridge" mcp < request.json > content.tmp
mv content.tmp content.json
unset bridge
'@
        [IO.File]::WriteAllText("$root\.bash_profile", $profileText.Replace([string][char]13, ''))
    }
    $psi.EnvironmentVariables['MIDTERM_HOME'] = '0'
    $psi.EnvironmentVariables['MIDTERM_RENDER'] = $Mode
    $psi.EnvironmentVariables['MIDTERM_SCREENSHOT_NOW'] = $shot
    $p = [Diagnostics.Process]::Start($psi)
    $log = $p.StandardError.ReadToEndAsync()
    try {
        $until = [DateTime]::UtcNow.AddSeconds(25)
        while (!$p.HasExited -and [DateTime]::UtcNow -lt $until) {
            if ((Test-Path $shot) -and (Get-Item $shot).Length -gt 30000) { break }
            Start-Sleep -Milliseconds 100
        }
        if ($mcp) {
            $until = [DateTime]::UtcNow.AddSeconds(25)
            while (!(Test-Path "$root\panes.json") -and !$p.HasExited -and [DateTime]::UtcNow -lt $until) {
                Start-Sleep -Milliseconds 100
            }
            $reply = Get-Content -Raw "$root\panes.json" | ConvertFrom-Json
            $listing = $reply.result.content[0].text | ConvertFrom-Json
            $pane = $listing.panes[0]
            if ($pane.kind -ne 'terminal' -or !$pane.you -or $listing.you -ne $pane.pane) {
                throw "MCP did not resolve its own terminal: $reply"
            }
            $request = @{jsonrpc='2.0'; id=2; method='tools/call'; params=@{name='read_pane'; arguments=@{pane=$listing.you; lines=30}}}
            $request | ConvertTo-Json -Depth 4 -Compress | Set-Content -Encoding ascii "$root\request.tmp"
            Move-Item "$root\request.tmp" "$root\request.json"
            while (!(Test-Path "$root\content.json") -and !$p.HasExited -and [DateTime]::UtcNow -lt $until) {
                Start-Sleep -Milliseconds 100
            }
            $reply = Get-Content -Raw "$root\content.json" | ConvertFrom-Json
            if ($reply.result.content[0].text -notmatch 'midterm-bridge-42') { throw "MCP read failed: $reply" }
            Write-Host "MCP listed and read terminal $($listing.you) through named pipes"
        }
        Start-Sleep -Seconds 2
        if ($p.HasExited -or !(Test-Path $shot)) { throw "No frame ($Mode, $Shell)" }
        [void]$p.CloseMainWindow()
        if (!$p.WaitForExit(10000)) { throw 'Closing the terminal timed out' }
        if ($p.ExitCode -ne 0) { throw "Window exited with $($p.ExitCode)" }
        $bytes = [IO.File]::ReadAllBytes($shot)
        $header = [Text.Encoding]::ASCII.GetString($bytes, 0, 40)
        if ($header -notmatch '^P6\n(\d+) (\d+)\n255\n') { throw 'Invalid PPM' }
        $offset = $Matches[0].Length
        $pixels = [int]$Matches[1] * [int]$Matches[2]
        if ($pixels -lt 10000 -or $bytes.Length -ne $offset + $pixels * 3) { throw 'Incomplete frame' }
        $colors = [Collections.Generic.HashSet[int]]::new()
        for ($i = $offset; $i -lt $bytes.Length -and $colors.Count -lt 64; $i += 3) {
            [void]$colors.Add(65536 * $bytes[$i] + 256 * $bytes[$i + 1] + $bytes[$i + 2])
        }
        if ($colors.Count -lt 32) { throw 'Blank window' }
        if ($Mode -eq 'warp' -and ($log.Result -notmatch 'Direct3D 12 \(' -or $log.Result -match 'usando CPU')) {
            throw 'Unexpected renderer fallback'
        }
        if ($env:MIDTERM_TEST_FRAMES) {
            $out = New-Item -ItemType Directory -Force $env:MIDTERM_TEST_FRAMES
            Copy-Item $shot "$out/$Arch-$Shell-$Mode.ppm"
        }
        Write-Host "$Shell / $Mode rendered $pixels pixels"
    } finally {
        if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
        if ($log.Wait(5000)) { Write-Host $log.Result }
        $p.Dispose()
        Remove-Item -Recurse -Force -LiteralPath $root
    }
}

function Invoke-Msi([string]$Action) {
    $log = "$env:RUNNER_TEMP\midterm-$Action.log"
    $p = Start-Process msiexec.exe -ArgumentList "/$Action ""$base.msi"" /qn /norestart /l*v ""$log""" -Wait -PassThru
    if ($p.ExitCode -ne 0) {
        Select-String -Path $log -Pattern 'Return value 3' -Context 6,1 | Out-Host
        throw "MSI /$Action failed: $($p.ExitCode)"
    }
}

if ($Installer) {
    if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
        throw 'Installer smoke tests need a fresh GitHub-hosted runner'
    }
    $exe = "$env:LOCALAPPDATA\Programs\Midterm\midterm.exe"
    $shortcut = "$([Environment]::GetFolderPath('Programs'))\Midterm.lnk"
    $appId = 'HKCU:\Software\Classes\AppUserModelId\dev.midu.midterm'
    if ((Test-Path $exe) -or (Test-Path $shortcut) -or (Test-Path $appId)) { throw 'Midterm is already installed' }
    Invoke-Msi 'i'
    try {
        Test-Version $exe
        if ((Get-FileHash $exe).Hash -ne (Get-FileHash "$base.exe").Hash) { throw 'Installed binary is different' }
        if (!(Test-Path $shortcut) -or !(Test-Path $appId)) { throw 'Start menu registration missing' }
        $target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
        if ($target -ne $exe) { throw "Unexpected shortcut target: $target" }
    } finally { Invoke-Msi 'x' }
    if ((Test-Path $exe) -or (Test-Path $shortcut) -or (Test-Path $appId)) { throw 'Incomplete uninstall' }
    Write-Host "Installed and removed the $Arch MSI"
} else {
    Test-Version "$base.exe"
    Test-Window 'warp' 'powershell'
    Test-Window 'cpu' 'cmd'
    if ($env:GITHUB_ACTIONS -eq 'true') { Test-Window 'auto' 'git-bash' }
}
