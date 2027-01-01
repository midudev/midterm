# Windows PowerShell 5.1 y PowerShell 7. Conserva el perfil y PSReadLine del usuario.
# Consume la clave en la propia shell para que los programas no la hereden.
$global:__midtermKey = $env:MIDTERM_KEY
$env:MIDTERM_KEY = $null
$global:__midtermRun = $env:MIDTERM_RUN
$env:MIDTERM_RUN = $null
$global:__midtermPrompt = $function:prompt
$global:__midtermActive = $false
$global:__midtermEsc = [char]27
$global:__midtermBell = [char]7

function global:prompt {
    $ok = $?
    $code = $global:LASTEXITCODE
    $esc = $global:__midtermEsc
    $bel = $global:__midtermBell
    if ($global:__midtermActive) {
        if ($ok) { $code = 0 } elseif (!$code) { $code = 1 }
        [Console]::Write(('{0}]133;D;{1}{2}' -f $esc, $code, $bel))
        $global:__midtermActive = $false
    }
    $dir = $ExecutionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath
    [Console]::Write(('{0}]133;A;k={1};cwd={2}{3}' -f $esc, $global:__midtermKey, $dir, $bel))
    if ($global:__midtermPrompt) { $text = & $global:__midtermPrompt }
    if (!$text) { $text = 'PS ' + $pwd + '> ' }
    return ([string]$text + $esc + ']133;B' + $bel)
}

if (Get-Command PSConsoleHostReadLine -ErrorAction SilentlyContinue) {
    $global:__midtermReadLine = $function:PSConsoleHostReadLine
    function global:PSConsoleHostReadLine {
        $line = & $global:__midtermReadLine
        if ($null -ne $line) {
            # La orden tal cual: los caracteres de control y el propio % van como %XX.
            $cmd = [regex]::Replace($line, '[\x00-\x1f\x7f%]', { param($m) '%{0:X2}' -f [int][char]$m.Value })
            [Console]::Write(('{0}]133;C;k={1};cmdline_url={2}{3}' -f $global:__midtermEsc, $global:__midtermKey, $cmd, $global:__midtermBell))
            $global:__midtermActive = $true
        }
        return $line
    }
}

# Solo reanudamos las órdenes generadas por midterm, sin evaluar texto de una sesión.
if ($global:__midtermRun -match '^\s*claude --resume ([a-zA-Z0-9_-]+)$') {
    claude --resume $Matches[1]
} elseif ($global:__midtermRun -match '^\s*codex resume ([a-zA-Z0-9_-]+)$') {
    codex resume $Matches[1]
}
$global:__midtermRun = $null
