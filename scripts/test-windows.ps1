# UI tests run against the production binary with a separate profile.
# The MSI test is only allowed on a disposable Actions runner.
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

function Invoke-MidtermCli([string]$Exe, [string]$Option, [int]$ExpectedCode = 0) {
    $psi = [Diagnostics.ProcessStartInfo]::new($Exe, $Option)
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $p = [Diagnostics.Process]::Start($psi)
    try {
        # Read while the process writes. The licenses output exceeds the pipe buffer size.
        $stdout = $p.StandardOutput.ReadToEndAsync()
        $stderr = $p.StandardError.ReadToEndAsync()
        if (!$p.WaitForExit(10000)) { $p.Kill(); throw "$Option timed out" }
        if ($p.ExitCode -ne $ExpectedCode) { throw "$Option returned $($p.ExitCode): $($stderr.Result)" }
        return $stdout.Result.Trim()
    } finally { $p.Dispose() }
}

function Test-Cli([string]$Exe) {
    $out = Invoke-MidtermCli $Exe '--version'
    if ($out -ne "midterm $version") { throw "Version check failed: $out" }
    if ((Invoke-MidtermCli $Exe '--help') -notmatch '--shell') { throw 'Missing shell profiles in help' }
    $licenses = Invoke-MidtermCli $Exe '--licenses'
    if ($licenses -notmatch 'Material Extensions') { throw 'Missing icon license' }
    if ($licenses -notmatch 'alacritty_terminal v') { throw 'Missing third-party notices' }
    $null = Invoke-MidtermCli $Exe '--cwd' 2
    $null = Invoke-MidtermCli $Exe "--cwd ""$Exe""" 2
    $null = Invoke-MidtermCli $Exe '--shell' 2
    $null = Invoke-MidtermCli $Exe '--finish-update' 2
    Write-Host "$out ($Arch)"
}

function Remove-TestProfile([string]$Root) {
    # ConPTY closes the shell on another thread. It may still hold its working directory
    # briefly after WaitForExit confirms the window has closed.
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (Test-Path -LiteralPath $Root) {
        try {
            Remove-Item -Recurse -Force -LiteralPath $Root -ErrorAction Stop
        } catch [IO.IOException], [UnauthorizedAccessException] {
            if ($timer.ElapsedMilliseconds -ge 10000) { throw }
            Start-Sleep -Milliseconds 100
        }
    }
}

function Test-Window([string]$Mode, [string]$Shell) {
    $root = Join-Path ([IO.Path]::GetTempPath()) "Midterm test $([guid]::NewGuid())"
    $conf = New-Item -ItemType Directory -Force "$root\midterm"
    $mcp = $Shell -eq 'git-bash'
    $tools = if ($mcp) { 'true' } else { 'false' }
    @("agent_tools = $tools", 'update_agents = false', 'check_updates = false', 'restore_session = false', 'animations = false') |
        Set-Content -Encoding ascii "$conf\config.toml"
    $shot = "$root\screen.ppm"
    # Git Bash and its MCP client test a relative path containing spaces.
    $cwd = if ($mcp) { Split-Path -Leaf $root } else { $root }
    $psi = [Diagnostics.ProcessStartInfo]::new("$base.exe", "--shell $Shell --cwd ""$cwd""")
    $psi.WorkingDirectory = Split-Path -Parent $root
    $psi.UseShellExecute = $false
    $psi.RedirectStandardError = $true
    foreach ($name in @('APPDATA','LOCALAPPDATA','XDG_CONFIG_HOME','USERPROFILE','HOME')) {
        $psi.EnvironmentVariables[$name] = $root
    }
    if ($mcp) {
        # A real client of the app from the ConPTY shell, in a disposable HOME.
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
        $ready = $false
        while (!$p.HasExited -and [DateTime]::UtcNow -lt $until) {
            $p.Refresh()
            if ($p.MainWindowHandle -ne [IntPtr]::Zero -and (Test-Path $shot) -and (Get-Item $shot).Length -gt 30000) {
                $ready = $true
                break
            }
            Start-Sleep -Milliseconds 100
        }
        if (!$ready) { throw "No frame ($Mode, $Shell)" }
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
        # Each frame rewrites the PPM. Check the last one once the process exits.
        if (!$p.CloseMainWindow()) { throw "Closing the terminal failed ($Mode, $Shell)" }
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
        Remove-TestProfile $root
    }
}

function Test-PortableUpdate {
    # The installation, cache, and config exist only in this temporary folder.
    $name = "midterm-test-$([guid]::NewGuid().ToString('N'))"
    $root = Join-Path ([IO.Path]::GetTempPath()) "Midterm update $name"
    $stage = "$root\midterm\Cache\Update\midterm-test01"
    $exe = "$root\$name.exe"
    $shot = "$root\updated.ppm"
    $helper = $null
    $app = $null
    $failure = $null
    try {
        $null = New-Item -ItemType Directory -Force $stage
        @('agent_tools = false', 'update_agents = false', 'check_updates = false', 'restore_session = false') |
            Set-Content -Encoding ascii "$root\midterm\config.toml"
        Copy-Item "$base.exe" "$stage\midterm-updater.exe"
        Copy-Item "$base.exe" "$stage\replacement.exe"
        Copy-Item "$base.exe" $exe
        $previous = Start-Process "$env:SystemRoot\System32\cmd.exe" -ArgumentList '/d /c exit 0' -Wait -PassThru
        $oldPid = $previous.Id
        $previous.Dispose()
        [IO.File]::WriteAllText("$stage\.midterm-stage", "$oldPid")
        $psi = [Diagnostics.ProcessStartInfo]::new(
            "$stage\midterm-updater.exe", "--finish-update $oldPid win-portable ""$stage\replacement.exe"" ""$exe"""
        )
        $psi.UseShellExecute = $false
        foreach ($var in @('APPDATA','LOCALAPPDATA','USERPROFILE','HOME')) { $psi.EnvironmentVariables[$var] = $root }
        $psi.EnvironmentVariables['MIDTERM_RENDER'] = 'cpu'
        $psi.EnvironmentVariables['MIDTERM_HOME'] = '0'
        $psi.EnvironmentVariables['MIDTERM_SCREENSHOT_NOW'] = $shot
        $helper = [Diagnostics.Process]::Start($psi)
        if (!$helper.WaitForExit(15000)) { throw 'Update timed out' }
        if ($helper.ExitCode -ne 0) { throw "Update helper exited with $($helper.ExitCode)" }
        if ((Test-Path "$stage\replacement.exe") -or (Test-Path "$root\midterm\Cache\update-failed.txt")) {
            throw 'The portable executable was not replaced'
        }
        # Once is enough: the app keeps rewriting the file, and it is short while it does.
        $drawn = $false
        $until = [DateTime]::UtcNow.AddSeconds(25)
        while ([DateTime]::UtcNow -lt $until) {
            if ((Test-Path $shot) -and (Get-Item $shot).Length -gt 30000) { $drawn = $true; break }
            Start-Sleep -Milliseconds 100
        }
        $app = Get-Process -Name $name -ErrorAction Stop
        if ($app.Path -ne $exe -or !$drawn) {
            throw 'Updated app did not open a window'
        }
        # Get-Process needs the handle kept open to query the exit code.
        $null = $app.Handle
        if (!$app.CloseMainWindow()) { throw 'Updated app did not accept a window close request' }
        if (!$app.WaitForExit(10000) -or $app.ExitCode -ne 0) { throw 'Updated app did not close normally' }
        # The first frame may arrive while PowerShell is still starting up.
        # If it stays alive after the window closes, it keeps the profile directory locked.
        if ($env:GITHUB_ACTIONS -eq 'true') {
            $shells = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($app.Id)" |
                Where-Object { $_.Name -in 'powershell.exe','pwsh.exe','cmd.exe' })
            if ($shells.Count) { throw "Shell still running after close: $($shells.Name)" }
        }
        Write-Host "Replaced, relaunched and closed the $Arch portable app"
    } catch {
        $failure = $_
        throw
    } finally {
        if (!$app) { $app = Get-Process -Name $name -ErrorAction SilentlyContinue }
        foreach ($proc in @($helper, $app)) {
            if (!$proc) { continue }
            if (!$proc.HasExited) { $proc.Kill(); $proc.WaitForExit() }
            $proc.Dispose()
        }
        try { Remove-TestProfile $root } catch {
            # A directory lock must not mask the application failure.
            if (!$failure) { throw }
            Write-Warning $_.Exception.Message
        }
    }
}

function Invoke-Msi([string]$Action) {
    $log = "$env:RUNNER_TEMP\midterm-$Action.log"
    # Usually takes 2 s, but occasionally stalls waiting on its service: kill and retry once.
    foreach ($attempt in 1, 2) {
        $p = Start-Process msiexec.exe -ArgumentList "/$Action ""$base.msi"" /qn /norestart /l*v ""$log""" -PassThru
        $null = $p.Handle
        if ($p.WaitForExit(40000)) { break }
        Write-Host "::warning::msiexec /$Action did not finish in 40 s"
        Get-Content $log -Tail 15 -ErrorAction SilentlyContinue | Out-Host
        Get-Process msiexec -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        if ($attempt -eq 2) { throw "MSI /$Action timed out twice" }
    }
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
        Test-Cli $exe
        $iconsLicense = Join-Path (Split-Path $exe) 'LICENSE-File-Icons.txt'
        if (!(Test-Path $iconsLicense)) { throw 'Missing icon license' }
        if ((Get-FileHash $exe).Hash -ne (Get-FileHash "$base.exe").Hash) { throw 'Installed binary is different' }
        if (!(Test-Path $shortcut) -or !(Test-Path $appId)) { throw 'Start menu registration missing' }
        $target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
        if ($target -ne $exe) { throw "Unexpected shortcut target: $target" }
    } finally { Invoke-Msi 'x' }
    if ((Test-Path $exe) -or (Test-Path $shortcut) -or (Test-Path $appId)) { throw 'Incomplete uninstall' }
    Write-Host "Installed and removed the $Arch MSI"
} else {
    Test-Cli "$base.exe"
    Test-Window 'warp' 'powershell'
    Test-Window 'cpu' 'cmd'
    # Cover both the first cold start and subsequent launches.
    Test-PortableUpdate
    if ($env:GITHUB_ACTIONS -eq 'true') { Test-PortableUpdate }
    if ($env:GITHUB_ACTIONS -eq 'true') { Test-Window 'auto' 'git-bash' }
}
