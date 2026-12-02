# Dot-sourced by the launchers: finds the title's executable in a dump folder by what it is, not by its name.
# It is the .exe that is an Xbox build (a PE image with an `.xbld` section), not victory.exe; the largest when
# there are several. Windows PowerShell 5.1 and PowerShell 7. ASCII only.

# Whether the file at $Path is a PE image with an .xbld section.
function Test-XboxBuild([string]$Path) {
    $buf = New-Object byte[] 4096
    try {
        $stream = [IO.File]::OpenRead($Path)
        try { $n = $stream.Read($buf, 0, $buf.Length) } finally { $stream.Dispose() }
    } catch { return $false }
    if ($n -lt 0x40 -or $buf[0] -ne 0x4D -or $buf[1] -ne 0x5A) { return $false }
    $pe = [BitConverter]::ToInt32($buf, 0x3c)
    if ($pe -lt 0 -or $pe + 24 -gt $n -or [BitConverter]::ToUInt32($buf, $pe) -ne 0x4550) { return $false }
    $count = [BitConverter]::ToUInt16($buf, $pe + 6)
    $table = $pe + 24 + [BitConverter]::ToUInt16($buf, $pe + 20)
    for ($i = 0; $i -lt $count; $i++) {
        $at = $table + 40 * $i
        if ($at + 5 -gt $n) { break }
        if ([Text.Encoding]::ASCII.GetString($buf, $at, 5) -eq '.xbld') { return $true }
    }
    return $false
}

# The title's executable in folder $Dir, or $null.
function Find-TitleExe([string]$Dir) {
    if (-not $Dir -or -not (Test-Path -LiteralPath $Dir -PathType Container)) { return $null }
    $best = $null
    foreach ($file in Get-ChildItem -LiteralPath $Dir -Filter '*.exe' -File -ErrorAction SilentlyContinue) {
        if ($file.Name -like 'victory*.exe') { continue }
        if (-not (Test-XboxBuild $file.FullName)) { continue }
        if (-not $best -or $file.Length -gt $best.Length) { $best = $file }
    }
    if ($best) { return $best.FullName }
    return $null
}

# $Path as given when it is a file, else the title's executable in it when it is a folder, else $null.
function Resolve-TitleExe([string]$Path) {
    if (-not $Path) { return $null }
    if (Test-Path -LiteralPath $Path -PathType Container) { return Find-TitleExe $Path }
    if (Test-Path -LiteralPath $Path -PathType Leaf) { return (Resolve-Path -LiteralPath $Path).ProviderPath }
    return $null
}
