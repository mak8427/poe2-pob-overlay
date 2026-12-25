#Requires -Version 5.1
<#
.SYNOPSIS
    Fast Windows setup for Path of Building 2 (PoE2) + PoE 2 discovery & WSL2 bridge config.

.DESCRIPTION
    Honest status (poe2-pob-overlay v0.5.1):
      - The fullscreen in-game overlay HUD currently targets Linux Wayland (gtk4-layer-shell).
      - Native Windows overlay support is planned for v0.6.0 (see docs/FAST_SETUP.md & docs/WINDOWS.md).
      - Today on Windows 10/11, this script:
          1. Verifies or installs official Path of Building Community (PoE2) directly from
             https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/releases
             (note: winget's PathofBuildingCommunity.PathofBuildingCommunity is PoE 1 only).
          2. Auto-discovers your Windows PoB 2 Builds/ folder, Settings.xml, and PoE 2 Client.txt
             (Steam default, Steam libraryfolders.vdf secondary drives, standalone GGG, Epic Games).
          3. Outputs (and with -ConfigureWsl, writes) a ready-to-use WSL2 config.toml so you can
             immediately run the Firefox Trade Batch Ranker (http://127.0.0.1:47621), live GGG
             character auto-sync, and PowerShell CLI pricing via WSL2.

.PARAMETER PobInstallMode
    Setup    (default) - Download and run official PathOfBuildingCommunity-PoE2-Setup.exe
    Portable           - Download and extract PathOfBuildingCommunity-PoE2-Portable.zip
    Skip               - Skip PoB 2 installation; only run path discovery & WSL2 config

.PARAMETER Silent
    Pass /S to the NSIS Setup installer and skip interactive confirmation prompts.

.PARAMETER ConfigureWsl
    Write the discovered /mnt/<drive>/... paths into ~/.config/poe2-pob-overlay/config.toml
    inside WSL2 without overwriting unrelated settings.

.PARAMETER WslDistro
    Optional WSL2 distribution name (e.g. "Ubuntu-24.04" or "archlinux"). Defaults to your
    default WSL distribution when omitted.

.PARAMETER DryRun
    Show what would be downloaded or modified without making changes.

.EXAMPLE
    .\scripts\setup-windows.ps1
.EXAMPLE
    .\scripts\setup-windows.ps1 -PobInstallMode Portable -ConfigureWsl
.EXAMPLE
    .\scripts\setup-windows.ps1 -PobInstallMode Skip -ConfigureWsl -WslDistro Ubuntu
#>
[CmdletBinding()]
param(
    [ValidateSet('Setup', 'Portable', 'Skip')]
    [string]$PobInstallMode = 'Setup',

    [switch]$Silent,
    [switch]$ConfigureWsl,
    [string]$WslDistro = '',
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Ensure TLS 1.2 on Windows PowerShell 5.1 for GitHub API downloads
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # PowerShell 7+ negotiates modern TLS automatically
}

function Write-Step  { param([string]$Msg) Write-Host "==> $Msg" -ForegroundColor Cyan }
function Write-Ok    { param([string]$Msg) Write-Host "  [OK] $Msg" -ForegroundColor Green }
function Write-Warn  { param([string]$Msg) Write-Host "  [WARN] $Msg" -ForegroundColor Yellow }
function Write-Fail  { param([string]$Msg) Write-Host "  [ERR] $Msg" -ForegroundColor Red }

function Convert-ToWslPath {
    param([Parameter(Mandatory)][string]$WindowsPath)
    $full = $WindowsPath.Trim()
    if ($full -match '^([A-Za-z]):[\\/](.*)$') {
        $drive = $Matches[1].ToLowerInvariant()
        $rest  = $Matches[2] -replace '\\', '/'
        return "/mnt/$drive/$rest"
    }
    return ($full -replace '\\', '/')
}

function Convert-ToTomlString {
    param([Parameter(Mandatory)][string]$Value)
    return ($Value -replace '\\', '\\' -replace '"', '\"')
}

function Find-ExistingPob2 {
    $candidates = @(
        (Join-Path $env:APPDATA 'Path of Building Community (PoE2)'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Path of Building Community (PoE2)'),
        (Join-Path $env:PROGRAMDATA 'Path of Building Community (PoE2)'),
        'C:\Program Files\Path of Building Community (PoE2)',
        'C:\Program Files (x86)\Path of Building Community (PoE2)'
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) }

    foreach ($dir in $candidates) {
        if ((Test-Path -LiteralPath (Join-Path $dir 'Launch.lua')) -or
            (Test-Path -LiteralPath (Join-Path $dir 'Path of Building-PoE2.exe')) -or
            (Test-Path -LiteralPath (Join-Path $dir 'src\Launch.lua'))) {
            return $dir
        }
    }

    # Check standard Windows Uninstall registry keys for custom install locations
    $regRoots = @(
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )
    foreach ($root in $regRoots) {
        $items = Get-ItemProperty -Path $root -ErrorAction SilentlyContinue
        foreach ($item in $items) {
            $nameProp = $item.PSObject.Properties['DisplayName']
            $locProp  = $item.PSObject.Properties['InstallLocation']
            if ($nameProp -and $nameProp.Value -match 'Path of Building.*PoE\s*2' -and
                $locProp -and $locProp.Value -and (Test-Path -LiteralPath $locProp.Value)) {
                return $locProp.Value.TrimEnd('\')
            }
        }
    }

    return $null
}

function Install-OfficialPob2 {
    param(
        [string]$Mode,
        [switch]$SilentInstall,
        [switch]$DryRunMode
    )

    $apiUrl = 'https://api.github.com/repos/PathOfBuildingCommunity/PathOfBuilding-PoE2/releases/latest'
    Write-Step "Querying latest Path of Building Community (PoE2) release from GitHub..."

    $headers = @{
        'User-Agent' = 'poe2-pob-overlay-setup-windows'
        'Accept'     = 'application/vnd.github+json'
    }
    $release = Invoke-RestMethod -Uri $apiUrl -Headers $headers -TimeoutSec 20
    $tag = [string]$release.tag_name

    $assetPattern = if ($Mode -eq 'Portable') { 'Portable\.zip$' } else { 'Setup\.exe$' }
    $asset = $release.assets | Where-Object { $_.name -match $assetPattern } | Select-Object -First 1
    if (-not $asset) {
        throw "Could not find matching PoB 2 asset ($assetPattern) in release $tag."
    }

    $downloadUrl = [string]$asset.browser_download_url
    $assetName   = [string]$asset.name
    $sizeMb      = [math]::Round(($asset.size / 1MB), 1)
    Write-Ok "Found official PoB 2 $tag -> $assetName ($sizeMb MiB)"

    if ($DryRunMode) {
        Write-Host "  [dry-run] Would download: $downloadUrl" -ForegroundColor DarkGray
        if ($Mode -eq 'Portable') {
            $dest = Join-Path $env:LOCALAPPDATA 'Programs\Path of Building Community (PoE2)'
            Write-Host "  [dry-run] Would extract portable archive to: $dest" -ForegroundColor DarkGray
            return $dest
        } else {
            $argsPreview = if ($SilentInstall) { '/S' } else { '(interactive wizard)' }
            Write-Host "  [dry-run] Would launch installer: $assetName $argsPreview" -ForegroundColor DarkGray
        }
        return $null
    }

    $tmpPath = Join-Path $env:TEMP $assetName
    Write-Step "Downloading $assetName ($sizeMb MiB)..."
    $prevProgress = $ProgressPreference
    $ProgressPreference = 'SilentlyContinue'
    try {
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $downloadUrl -OutFile $tmpPath -Headers @{ 'User-Agent' = 'poe2-pob-overlay-setup-windows' }
        } finally {
            $ProgressPreference = $prevProgress
        }

        if ($Mode -eq 'Portable') {
            $destDir = Join-Path $env:LOCALAPPDATA 'Programs\Path of Building Community (PoE2)'
            Write-Step "Extracting portable PoB 2 to $destDir..."
            New-Item -ItemType Directory -Path $destDir -Force | Out-Null
            Expand-Archive -LiteralPath $tmpPath -DestinationPath $destDir -Force
            Write-Ok "Extracted portable PoB 2 to $destDir"
            return $destDir
        }

        Write-Step "Running official Path of Building 2 installer..."
        $startParams = @{
            FilePath = $tmpPath
            Wait     = $true
            PassThru = $true
        }
        if ($SilentInstall) {
            $startParams['ArgumentList'] = @('/S')
        }
        $proc = Start-Process @startParams
        if ($proc.ExitCode -ne 0) {
            throw "PoB 2 installer exited with code $($proc.ExitCode)."
        }
        Write-Ok "Path of Building 2 ($tag) installed."
        return (Find-ExistingPob2)
    } finally {
        Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
    }
}

function Find-Pob2UserData {
    param([string]$InstallDir)

    $docs = [Environment]::GetFolderPath('MyDocuments')
    $buildCandidates = @()
    if ($docs) {
        $buildCandidates += (Join-Path $docs 'Path of Building (PoE2)\Builds')
    }
    if ($env:APPDATA) {
        $buildCandidates += (Join-Path $env:APPDATA 'Path of Building (PoE2)\Builds')
    }
    if ($InstallDir) {
        $buildCandidates += (Join-Path $InstallDir 'Builds')
        $buildCandidates += (Join-Path $InstallDir 'userdata\Path of Building (PoE2)\Builds')
    }

    $buildsDir = $null
    foreach ($c in $buildCandidates) {
        if ($c -and (Test-Path -LiteralPath $c -PathType Container)) {
            $buildsDir = $c
            break
        }
    }

    $settingsCandidates = @()
    if ($buildsDir) {
        $settingsCandidates += (Join-Path (Split-Path -Parent $buildsDir) 'Settings.xml')
    }
    if ($docs) {
        $settingsCandidates += (Join-Path $docs 'Path of Building (PoE2)\Settings.xml')
    }
    if ($env:APPDATA) {
        $settingsCandidates += (Join-Path $env:APPDATA 'Path of Building (PoE2)\Settings.xml')
    }
    if ($InstallDir) {
        $settingsCandidates += (Join-Path $InstallDir 'Settings.xml')
    }

    $settingsXml = $null
    foreach ($s in $settingsCandidates) {
        if ($s -and (Test-Path -LiteralPath $s -PathType Leaf)) {
            $settingsXml = $s
            break
        }
    }

    return [PSCustomObject]@{
        BuildsDir   = $buildsDir
        SettingsXml = $settingsXml
    }
}

function Get-SteamLibraryFolders {
    $steamRoots = New-Object System.Collections.Generic.List[string]

    try {
        $reg = Get-ItemProperty -Path 'HKCU:\Software\Valve\Steam' -ErrorAction SilentlyContinue
        if ($reg -and $reg.SteamPath) {
            $steamRoots.Add(($reg.SteamPath -replace '/', '\'))
        }
    } catch { }

    foreach ($fallback in @('C:\Program Files (x86)\Steam', 'C:\Program Files\Steam')) {
        if (Test-Path -LiteralPath $fallback) {
            $steamRoots.Add($fallback)
        }
    }

    $libraries = New-Object System.Collections.Generic.List[string]
    foreach ($root in ($steamRoots | Select-Object -Unique)) {
        $libraries.Add($root)
        foreach ($relVdf in @('steamapps\libraryfolders.vdf', 'config\libraryfolders.vdf')) {
            $vdf = Join-Path $root $relVdf
            if (-not (Test-Path -LiteralPath $vdf -PathType Leaf)) { continue }
            foreach ($line in (Get-Content -LiteralPath $vdf -ErrorAction SilentlyContinue)) {
                if ($line -match '^\s*"(?:path|\d+)"\s+"([A-Za-z]:[^"]+)"') {
                    $lib = $Matches[1] -replace '\\\\', '\'
                    if ($lib -and (Test-Path -LiteralPath $lib)) {
                        $libraries.Add($lib)
                    }
                }
            }
        }
    }

    return ($libraries | Select-Object -Unique)
}

function Find-Poe2ClientTxt {
    # 1. Steam default + secondary Steam libraries from libraryfolders.vdf
    foreach ($lib in (Get-SteamLibraryFolders)) {
        $cand = Join-Path $lib 'steamapps\common\Path of Exile 2\logs\Client.txt'
        if (Test-Path -LiteralPath $cand -PathType Leaf) {
            return [PSCustomObject]@{ Path = $cand; Source = 'Steam' }
        }
    }

    # 2. Standalone Grinding Gear Games & Epic Games installs
    $standaloneCandidates = @(
        @{ Path = 'C:\Program Files (x86)\Grinding Gear Games\Path of Exile 2\logs\Client.txt'; Source = 'Standalone GGG' },
        @{ Path = 'C:\Program Files\Grinding Gear Games\Path of Exile 2\logs\Client.txt';       Source = 'Standalone GGG' },
        @{ Path = 'C:\Program Files\Epic Games\PathOfExile2\logs\Client.txt';                   Source = 'Epic Games' }
    )
    foreach ($entry in $standaloneCandidates) {
        if (Test-Path -LiteralPath $entry.Path -PathType Leaf) {
            return [PSCustomObject]$entry
        }
    }

    # 3. Registry uninstall fallback for non-C: standalone installs
    $regRoots = @(
        'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )
    foreach ($root in $regRoots) {
        foreach ($item in (Get-ItemProperty -Path $root -ErrorAction SilentlyContinue)) {
            $nameProp = $item.PSObject.Properties['DisplayName']
            $locProp  = $item.PSObject.Properties['InstallLocation']
            if ($nameProp -and $nameProp.Value -match 'Path of Exile 2' -and $locProp -and $locProp.Value) {
                $cand = Join-Path $locProp.Value 'logs\Client.txt'
                if (Test-Path -LiteralPath $cand -PathType Leaf) {
                    return [PSCustomObject]@{ Path = $cand; Source = 'Registry install' }
                }
            }
        }
    }

    return $null
}

function Set-WslConfigPaths {
    param(
        [string]$Distro,
        [string]$WslBuildsDir,
        [string]$WslSettingsXml,
        [string]$WslClientTxt,
        [switch]$DryRunMode
    )

    $wslExe = Get-Command wsl.exe -ErrorAction SilentlyContinue
    if (-not $wslExe) {
        Write-Warn "wsl.exe was not found. Install WSL2 first with: wsl --install"
        return
    }

    $wslBaseArgs = @()
    if ($Distro) {
        $wslBaseArgs += @('-d', $Distro)
    }

    if ($DryRunMode) {
        $targetLabel = if ($Distro) { "WSL distro '$Distro'" } else { 'default WSL distro' }
        Write-Step "[dry-run] Would update ~/.config/poe2-pob-overlay/config.toml inside $targetLabel"
        return
    }

    Write-Step "Writing discovered Windows paths into WSL2 ~/.config/poe2-pob-overlay/config.toml..."

    $pyMerge = @'
import os, re, sys, tempfile

xdg_cfg = (os.environ.get("XDG_CONFIG_HOME") or "").strip()
default_cfg = os.path.join(xdg_cfg, "poe2-pob-overlay", "config.toml") if xdg_cfg else "~/.config/poe2-pob-overlay/config.toml"
cfg_path = os.path.expanduser(os.environ.get("POE2_OVERLAY_CONFIG") or default_cfg)
updates = []
if os.environ.get("WIN_POB_BUILDS"):
    updates.append(("paths", "pob_builds_dir", os.environ["WIN_POB_BUILDS"]))
if os.environ.get("WIN_POB_SETTINGS"):
    updates.append(("paths", "pob_settings_xml", os.environ["WIN_POB_SETTINGS"]))
if os.environ.get("WIN_CLIENT_TXT"):
    updates.append(("sync", "client_log_path", os.environ["WIN_CLIENT_TXT"]))

if not updates:
    print("No paths to write.")
    sys.exit(0)

os.makedirs(os.path.dirname(cfg_path), exist_ok=True)
lines = []
if os.path.exists(cfg_path):
    with open(cfg_path, "r", encoding="utf-8") as f:
        lines = f.read().splitlines()
else:
    lines = [
        "# poe2-pob-overlay configuration (auto-reloaded on save)",
        "# Auto-configured by scripts/setup-windows.ps1 (WSL2 bridge)",
        "",
    ]

def toml_escape(v):
    return v.replace("\\", "\\\\").replace('"', '\\"')

def upsert(lines_in, section, key, value):
    sec_re = re.compile(r"^\s*\[" + re.escape(section) + r"\]\s*(#.*)?$")
    any_sec_re = re.compile(r"^\s*\[")
    key_re = re.compile(r"^\s*" + re.escape(key) + r"\s*=")
    new_line = f'{key} = "{toml_escape(value)}"'

    sec_idx = None
    sec_end = len(lines_in)
    for i, ln in enumerate(lines_in):
        if sec_idx is None:
            if sec_re.match(ln):
                sec_idx = i
        else:
            if any_sec_re.match(ln):
                sec_end = i
                break

    if sec_idx is None:
        if lines_in and lines_in[-1].strip() != "":
            lines_in.append("")
        lines_in.append(f"[{section}]")
        lines_in.append(new_line)
        return lines_in

    for i in range(sec_idx + 1, sec_end):
        if key_re.match(lines_in[i]):
            lines_in[i] = new_line
            return lines_in

    lines_in.insert(sec_idx + 1, new_line)
    return lines_in

for sec, k, v in updates:
    lines = upsert(lines, sec, k, v)

fd, tmp = tempfile.mkstemp(prefix=".config.toml.tmp.", dir=os.path.dirname(cfg_path))
try:
    with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    os.replace(tmp, cfg_path)
except Exception:
    if os.path.exists(tmp):
        os.unlink(tmp)
    raise

print(f"Updated {cfg_path}")
'@

    $payloadObj = @{
        WIN_POB_BUILDS   = $(if ($WslBuildsDir) { $WslBuildsDir } else { '' })
        WIN_POB_SETTINGS = $(if ($WslSettingsXml) { $WslSettingsXml } else { '' })
        WIN_CLIENT_TXT   = $(if ($WslClientTxt) { $WslClientTxt } else { '' })
    }
    $b64Payload = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(($payloadObj | ConvertTo-Json -Compress)))
    $pyWrapped = @"
import base64, json, os
_vals = json.loads(base64.b64decode('$b64Payload').decode('utf-8'))
for _k, _v in _vals.items():
    os.environ[_k] = _v
"@ + "`n" + $pyMerge

    # Pipe script via stdin to `python3 -` so Windows PowerShell 5.1 never mangles quotes or apostrophes.
    $pyWrapped | & wsl.exe @wslBaseArgs -- python3 -
    if ($LASTEXITCODE -eq 0) {
        Write-Ok "WSL2 config.toml updated safely."
    } else {
        Write-Warn "WSL2 config update returned exit code $LASTEXITCODE (ensure python3 is installed in WSL2, or paste the TOML block above manually)."
    }
}

# ── Main ─────────────────────────────────────────────────────────────────────

Write-Host ""
Write-Host "poe2-pob-overlay — Windows PoB 2 & WSL2 Bridge Setup" -ForegroundColor Cyan
Write-Host "====================================================" -ForegroundColor DarkCyan
Write-Host "  Note: Native Windows in-game HUD support is planned for v0.6.0." -ForegroundColor Yellow
Write-Host "        Today this script sets up official Windows PoB 2, discovers PoE 2" -ForegroundColor Gray
Write-Host "        paths, and prepares the WSL2 Trade Ranker + CLI Price Checker bridge." -ForegroundColor Gray
Write-Host ""

# 1. Path of Building 2 (PoE2)
Write-Step "Checking for Path of Building Community (PoE2)..."
$pobInstallDir = Find-ExistingPob2
if ($pobInstallDir) {
    Write-Ok "Path of Building 2 already installed: $pobInstallDir"
} elseif ($PobInstallMode -eq 'Skip') {
    Write-Warn "Path of Building 2 not detected (skipped due to -PobInstallMode Skip)."
} else {
    Write-Warn "Path of Building 2 not found in standard Windows locations."
    $pobInstallDir = Install-OfficialPob2 -Mode $PobInstallMode -SilentInstall:$Silent -DryRunMode:$DryRun
}

# 2. Discover PoB 2 Builds/ & Settings.xml
Write-Step "Discovering PoB 2 Builds/ folder & Settings.xml..."
$userData = Find-Pob2UserData -InstallDir $pobInstallDir
if ($userData.BuildsDir) {
    $xmlCount = @(Get-ChildItem -LiteralPath $userData.BuildsDir -Filter '*.xml' -Recurse -Depth 2 -ErrorAction SilentlyContinue).Count
    Write-Ok "PoB 2 Builds folder: $($userData.BuildsDir) ($xmlCount saved build(s))"
} else {
    Write-Warn "PoB 2 Builds folder not created yet (launch Path of Building 2 once and save your character build)."
}
if ($userData.SettingsXml) {
    Write-Ok "PoB 2 Settings.xml:  $($userData.SettingsXml)"
} else {
    Write-Warn "PoB 2 Settings.xml not found yet (created after first PoB 2 launch & GGG OAuth sign-in)."
}

# 3. Discover PoE 2 Client.txt
Write-Step "Discovering Path of Exile 2 Client.txt..."
$clientInfo = Find-Poe2ClientTxt
if ($clientInfo) {
    Write-Ok "PoE 2 Client.txt ($($clientInfo.Source)): $($clientInfo.Path)"
} else {
    Write-Warn "PoE 2 Client.txt not found (checked Steam libraryfolders.vdf, standalone GGG, Epic Games)."
}

# 4. Compute WSL2 /mnt/<drive>/... bridge paths
if ($PobInstallMode -eq 'Portable' -and $pobInstallDir) {
    $defaultPobRoot = $pobInstallDir
} else {
    $defaultPobRoot = Join-Path ([Environment]::GetFolderPath('MyDocuments')) 'Path of Building (PoE2)'
}
$defaultPobBuilds = Join-Path $defaultPobRoot 'Builds'
$defaultPobXml    = Join-Path $defaultPobRoot 'Settings.xml'

$wslBuilds   = Convert-ToWslPath $(if ($userData.BuildsDir)   { $userData.BuildsDir }   else { $defaultPobBuilds })
$wslSettings = Convert-ToWslPath $(if ($userData.SettingsXml) { $userData.SettingsXml } else { $defaultPobXml })
$wslClient   = if ($clientInfo) { Convert-ToWslPath $clientInfo.Path } else { '' }

Write-Host ""
Write-Step "WSL2 ~/.config/poe2-pob-overlay/config.toml snippet"
Write-Host "  (Keep PoB 2's Lua engine inside WSL2 ext4 via ./scripts/setup-pob2.sh --method=headless" -ForegroundColor DarkGray
Write-Host "   for fast LuaJIT startup, while reading live builds & Client.txt directly from Windows.)" -ForegroundColor DarkGray
Write-Host ""
Write-Host "  [paths]" -ForegroundColor White
Write-Host "  pob_builds_dir   = `"$(Convert-ToTomlString $wslBuilds)`"" -ForegroundColor Gray
Write-Host "  pob_settings_xml = `"$(Convert-ToTomlString $wslSettings)`"" -ForegroundColor Gray
if ($wslClient) {
    Write-Host ""
    Write-Host "  [sync]" -ForegroundColor White
    Write-Host "  client_log_path  = `"$(Convert-ToTomlString $wslClient)`"" -ForegroundColor Gray
}
Write-Host ""

if ($ConfigureWsl) {
    Set-WslConfigPaths `
        -Distro $WslDistro `
        -WslBuildsDir $wslBuilds `
        -WslSettingsXml $wslSettings `
        -WslClientTxt $wslClient `
        -DryRunMode:$DryRun
}

# 5. Concrete next steps
Write-Host "Next steps:" -ForegroundColor Green
Write-Host "  1. Open Path of Building 2 -> Import/Export Build -> Authorize with Path of Exile -> Save once."
Write-Host "  2. Inside WSL2 (Ubuntu 25.04+ or Arch WSL), install the engine + overlay:"
Write-Host "       ./scripts/setup-pob2.sh --method=headless --yes" -ForegroundColor White
Write-Host "       ./install.sh --install-deps --install-rustup --yes --no-start" -ForegroundColor White
if (-not $ConfigureWsl) {
    Write-Host "     (Tip: re-run this script with -ConfigureWsl to write the paths above into WSL2 automatically.)" -ForegroundColor DarkGray
}
Write-Host "  3. Start the WSL2 daemon (~/.local/bin/poe2-pob-overlay) and open http://127.0.0.1:47621/ in Windows Firefox."
Write-Host "  4. Instant CLI price check from Windows PowerShell:"
Write-Host "       Get-Clipboard -Raw | wsl ~/.local/bin/poe2-pob-overlay price -" -ForegroundColor White
Write-Host ""
