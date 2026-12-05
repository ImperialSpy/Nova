param([string]$NovaKey)

function Get-NovaLanguage([string]$Language, [string]$SettingsFile) {
    foreach ($tag in $Language, $env:NVRT_MENU_LANGUAGE) {
        if ($tag -and $tag.Trim()) { return $tag.Trim() }
    }

    $homeDir = if ($env:NVRT_HOME) { $env:NVRT_HOME } else { Join-Path $env:LOCALAPPDATA 'Nova' }
    foreach ($file in $SettingsFile, (Join-Path $homeDir 'Nova-settings.txt')) {
        if (!$file -or !(Test-Path -LiteralPath $file -PathType Leaf)) { continue }
        $saved = $null
        foreach ($line in Get-Content -LiteralPath $file -Encoding UTF8 -ErrorAction SilentlyContinue) {
            if ($line -match '^\s*NVRT_MENU_LANGUAGE\s*=(.*)$') { $saved = $Matches[1].Trim() }
        }
        if ($saved) { return $saved }
    }

    'auto'
}

function Read-NovaCatalog([string]$Path) {
    try {
        $json = Get-Content -LiteralPath $Path -Raw -Encoding UTF8 -ErrorAction Stop
        ConvertFrom-Json -InputObject $json -ErrorAction Stop
    }
    catch { }
}

function Get-NovaMessages([string]$Language) {
    if ($Language -in 'auto', 'system') { $Language = [Globalization.CultureInfo]::CurrentUICulture.Name }
    $tag = ($Language.Trim() -split '[.@]', 2)[0].Replace('_', '-')
    $dir = Join-Path (Split-Path $PSScriptRoot -Parent) 'locales'
    $english = Read-NovaCatalog (Join-Path $dir 'en.json')
    $selected = $null
    if ($tag -and $tag -ne 'en') {
        $catalogs = @($english)
        $catalogs += @(Get-ChildItem -LiteralPath $dir -Filter '*.json' -File -ErrorAction SilentlyContinue |
            Where-Object Name -ne 'en.json' | Sort-Object Name |
            ForEach-Object { Read-NovaCatalog $_.FullName })
        while ($tag) {
            $selected = $catalogs | Where-Object { $_.tag -eq $tag } | Select-Object -First 1
            if (!$selected) { $selected = $catalogs | Where-Object { $tag -in $_.aliases } | Select-Object -First 1 }
            if ($selected -or !$tag.Contains('-')) { break }
            $tag = $tag.Substring(0, $tag.LastIndexOf('-'))
        }
    }
    $messages = @{}
    foreach ($catalog in $english, $selected) {
        foreach ($entry in $catalog.messages.PSObject.Properties) {
            $messages[$entry.Name] = $entry.Value
        }
    }
    return $messages
}

function Get-NovaText([string]$Key) {
    if ($NovaMessages -and $NovaMessages.ContainsKey($Key)) { return $NovaMessages[$Key] }
    $Key
}

if ($NovaKey) {
    $NovaMessages = Get-NovaMessages (Get-NovaLanguage)
    [Console]::Error.WriteLine((Get-NovaText $NovaKey))
}
