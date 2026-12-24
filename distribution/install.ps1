# Installs the latest Ktrlr release of a channel on Windows, Stable unless you pick Dev:
#
#   powershell -c "irm https://github.com/hay-kot/ktrlr/releases/latest/download/install.ps1 | iex"
#   powershell -c "$env:KTRLR_CHANNEL='dev'; irm https://github.com/hay-kot/ktrlr/releases/latest/download/install.ps1 | iex"
#   powershell -File install.ps1 -Channel dev
#
# Until a first build is promoted to Stable, a default install takes Dev. A
# picked channel goes into a new settings.json (the app's updates) and a new
# daemon.json; existing files keep theirs. It never replaces an installed app
# with an older version.
# The app into %LOCALAPPDATA%\Programs\ktrlr (added to your PATH for
# `ktrlr`), Ktrlr in the Start menu. The app installs its pinned herdr-core
# itself on first start and keeps itself current after that. Running this
# again updates the app (an open one keeps running until it quits). No admin
# needed. The build is unsigned, so SmartScreen may ask before the first
# start. KTRLR_RELEASES_URL points elsewhere (tests).

# `irm | iex` passes no arguments: KTRLR_CHANNEL is the way to pick there.
param([string]$Channel = $env:KTRLR_CHANNEL)

# Its own scope: under `irm | iex` it would otherwise set the caller's variables.
& {
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

# throw, not exit: under `irm | iex`, exit would close the person's window.
function Fail($why) { throw "ktrlr: $why" }

$picked = [bool]$Channel
$channel = if ($Channel) { $Channel.ToLowerInvariant() } else { "stable" }
if ($channel -notin "stable", "dev") { Fail "no channel ${Channel}: pick dev or stable" }

$releases = if ($env:KTRLR_RELEASES_URL) { $env:KTRLR_RELEASES_URL.TrimEnd("/") } else { "https://github.com/hay-kot/ktrlr/releases" }
$dir = Join-Path $env:LOCALAPPDATA "Programs\ktrlr"
$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($arch -ne "AMD64") { Fail "no build for $arch Windows yet (x64 only); build from source: https://github.com/hay-kot/ktrlr#build-from-source" }
$target = "windows-x86_64"
# Windows' own tar: Git Bash's, often first on PATH, takes C:\ for a remote host.
$tar = Join-Path $env:SystemRoot "System32\tar.exe"
if (-not (Get-Command curl.exe -ErrorAction SilentlyContinue) -or -not (Test-Path $tar)) {
    Fail "needs curl.exe and tar.exe (Windows 10 1803 or newer)"
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) "ktrlr-install-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
$manifest = Join-Path $tmp "latest.json"
$archive = Join-Path $tmp "app.tar.gz"
$unpacked = Join-Path $tmp "ktrlr"
try {
    # One retry: a GitHub download hiccup should not end an install.
    function Get-Manifest($name) {
        foreach ($try in 1, 2) {
            curl.exe --proto-redir "=https" -fsSL "$releases/download/channels/$name.json" -o $manifest
            if (-not $LASTEXITCODE) { return $true }
        }
        return $false
    }
    if (-not (Get-Manifest $channel)) {
        if ($channel -ne "stable" -or $picked) { Fail "cannot read the $channel channel from $releases" }
        Write-Host "No Stable release to read yet; installing the Dev channel's latest."
        $channel = "dev"
        if (-not (Get-Manifest dev)) { Fail "cannot reach $releases" }
    }
    $m = Get-Content -Raw $manifest | ConvertFrom-Json
    $t = $m.targets.$target
    if (-not $t.url -or -not $t.sha256) { Fail "no build for $target yet; build from source: https://github.com/hay-kot/ktrlr#build-from-source" }

    $ktrl = Join-Path $dir "ktrl.exe"
    if (Test-Path $ktrl) {
        $installed = ((& $ktrl --version) -replace "^ktrl\s+", "").Trim()
        if ($installed -and [version]($installed -replace "-.*$", "") -gt [version]($m.version -replace "-.*$", "")) {
            Write-Host "Ktrlr $installed is installed, newer than the $channel channel's $($m.version); nothing changed."
            return
        }
    }

    Write-Host "Installing Ktrlr $($m.version) for $target..."
    curl.exe --proto-redir "=https" -fsSL $t.url -o $archive
    if ($LASTEXITCODE) { Fail "download failed: $($t.url)" }
    # .NET, not Get-FileHash: that one fails when PowerShell 7 starts 5.1.
    $stream = [IO.File]::OpenRead($archive)
    try { $got = -join ([Security.Cryptography.SHA256]::Create().ComputeHash($stream) | ForEach-Object { $_.ToString("x2") }) } finally { $stream.Close() }
    if ($got -ne $t.sha256) { Fail "the download is damaged (checksum mismatch); try again" }
    & $tar -xzf $archive -C $tmp
    if ($LASTEXITCODE -or -not (Test-Path (Join-Path $unpacked "ktrlr.exe"))) { Fail "the download holds no complete app" }

    # A running app's folder can be renamed, not deleted: the old one goes
    # now if it can, else on the next install.
    New-Item -ItemType Directory -Force (Split-Path $dir) | Out-Null
    Remove-Item -Recurse -Force "$dir.old" -ErrorAction SilentlyContinue
    if (Test-Path $dir) { Rename-Item $dir "$dir.old" }
    Move-Item $unpacked $dir
    Remove-Item -Recurse -Force "$dir.old" -ErrorAction SilentlyContinue

    # KTRLR_INSTALL_SKIP_SYSTEM (tests) leaves out the Start menu and the user PATH, which a test machine may not have.
    if (-not $env:KTRLR_INSTALL_SKIP_SYSTEM) {
        $exe = Join-Path $dir "ktrlr.exe"
        $menu = Join-Path ([Environment]::GetFolderPath("Programs")) "Ktrlr.lnk"
        $link = (New-Object -ComObject WScript.Shell).CreateShortcut($menu)
        $link.TargetPath = $exe
        $link.WorkingDirectory = $env:USERPROFILE
        $link.Description = "Terminals and coding agents that keep running"
        $link.Save()

        # The raw user PATH, so %VARIABLES% in it stay unexpanded and keep their type.
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
        $raw = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $listed = $raw -split ";" | Where-Object { $_.Trim().TrimEnd("\") -ieq $dir.TrimEnd("\") }
        if (-not $listed) {
            $kind = if ($key.GetValueNames() -contains "Path") { $key.GetValueKind("Path") } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
            $key.SetValue("Path", $(if ($raw) { "$($raw.TrimEnd(';'));$dir" } else { $dir }), $kind)
            # Setting any user variable tells running programs the environment changed.
            [Environment]::SetEnvironmentVariable("KTRLR_INSTALLING", "1", "User")
            [Environment]::SetEnvironmentVariable("KTRLR_INSTALLING", $null, "User")
        }
        $key.Close()
    }
    if (($env:Path -split ";") -notcontains $dir) { $env:Path += ";$dir" }

    # Only a picked channel is written, and only into a file that is not there yet:
    # without one, the app settles its own (Stable for a new install).
    if ($picked) {
        $configRoot = if ($env:XDG_CONFIG_HOME) { $env:XDG_CONFIG_HOME } else { Join-Path $env:USERPROFILE ".config" }
        $config = Join-Path $configRoot "ktrlr"
        New-Item -ItemType Directory -Force $config | Out-Null
        foreach ($file in "settings.json", "daemon.json") {
            $path = Join-Path $config $file
            if (Test-Path $path) {
                Write-Host "$path exists: set `"updates`": {`"channel`": `"$channel`"} there to change its channel."
            } else {
                # No BOM: Windows PowerShell's Set-Content -Encoding UTF8 writes one, and serde_json refuses it.
                [IO.File]::WriteAllText($path, "{`n  `"updates`": { `"channel`": `"$channel`" }`n}`n")
            }
        }
    }

    Write-Host "Ktrlr is installed. Open it from the Start menu, or run: ktrlr"
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
}
