<#
.SYNOPSIS
    One-click launcher for Rust barricade-server (Muldraugh) + 1 or 2 clean vanilla PZ 42.23.0 clients.
.DESCRIPTION
    Ensures the isolated sandbox exists (auto-running setup-clean-pz.ps1 if env.json is missing),
    writes a clean barricade.toml under <SandboxDir>\barricade-world, optionally wipes world.barricadedb* when
    -ResetWorld is passed, builds barricade-server, starts it in a dedicated visible PowerShell window,
    waits up to 15s for the UDP socket to bind, and launches 1 or 2 clean vanilla PZ clients.
    Slot 1 starts at full game volume. Slot 2 is muted. Pass -NoSound to mute both.
    Never modifies %USERPROFILE%\Zomboid or your Steam ProjectZomboid installation.
#>
[CmdletBinding()]
param(
    [ValidateSet(1, 2)][int]$Players = 1,
    [ValidateRange(1, 65535)][int]$Port = 16261,
    [switch]$ResetWorld,
    [switch]$Release,
    [switch]$Zombies,
    [switch]$NoVehicles,
    [switch]$NoSound,
    [string]$AdminUsers = '',
    [string]$SandboxPreset = '',
    [string]$SandboxDir = '',
    [string]$LogLevel = 'info,barricade_server=info'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SandboxDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:BARRICADE_SANDBOX_DIR)) {
        $SandboxDir = $env:BARRICADE_SANDBOX_DIR
    } else {
        $repoRootForSandbox = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')
        $repoParent = Split-Path -Parent $repoRootForSandbox
        $legacySibling = if (-not [string]::IsNullOrWhiteSpace($repoParent)) {
            Join-Path $repoParent 'Barricade-pz-clean'
        } else {
            ''
        }
        if (-not [string]::IsNullOrWhiteSpace($legacySibling) -and (Test-Path -LiteralPath (Join-Path $legacySibling 'env.json'))) {
            $SandboxDir = $legacySibling
        } else {
            $SandboxDir = Join-Path $env:LOCALAPPDATA 'barricade-pz-clean'
        }
    }
}

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $encoding = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($Path, $Content, $encoding)
}

function Escape-TomlString {
    param([Parameter(Mandatory = $true)][string]$Value)
    return ($Value -replace '\\', '\\' -replace '"', '\"')
}

function Escape-PsSingleQuoted {
    param([Parameter(Mandatory = $true)][string]$Value)
    return ($Value -replace "'", "''")
}

function Test-UdpPortBound {
    param([Parameter(Mandatory = $true)][int]$LocalPort)
    if (Get-Command Get-NetUDPEndpoint -ErrorAction SilentlyContinue) {
        $endpoints = @(Get-NetUDPEndpoint -LocalPort $LocalPort -ErrorAction SilentlyContinue)
        return ($endpoints.Count -gt 0)
    }
    $listeners = [System.Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveUdpListeners()
    foreach ($ep in $listeners) {
        if ($ep.Port -eq $LocalPort) {
            return $true
        }
    }
    return $false
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found in PATH. Install Rust or open a shell with cargo available.'
}

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')
$resolvedSandbox = [System.IO.Path]::GetFullPath($SandboxDir).TrimEnd('\')
$envJsonPath = Join-Path $resolvedSandbox 'env.json'

if (-not (Test-Path -LiteralPath $envJsonPath)) {
    Write-Host "Sandbox metadata not found at $envJsonPath. Running setup-clean-pz.ps1 first..." -ForegroundColor Yellow
    & (Join-Path $PSScriptRoot 'setup-clean-pz.ps1') -SandboxDir $resolvedSandbox
    if (-not (Test-Path -LiteralPath $envJsonPath)) {
        throw "setup-clean-pz.ps1 did not create '$envJsonPath'."
    }
}

$envData = Get-Content -LiteralPath $envJsonPath -Raw | ConvertFrom-Json
$resolvedGameDir = ''
foreach ($propName in @('GameDir', 'gameDir', 'clientDir')) {
    $prop = $envData.PSObject.Properties[$propName]
    if ($null -ne $prop -and -not [string]::IsNullOrWhiteSpace([string]$prop.Value)) {
        $candidate = [string]$prop.Value
        if (Test-Path -LiteralPath $candidate) {
            $resolvedGameDir = [System.IO.Path]::GetFullPath($candidate).TrimEnd('\')
            break
        }
    }
}
if ([string]::IsNullOrWhiteSpace($resolvedGameDir)) {
    throw "Could not resolve a valid Project Zomboid GameDir from '$envJsonPath'. Re-run setup-clean-pz.ps1."
}

$trimmedSandboxPreset = $SandboxPreset.Trim()
if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) {
    if ($trimmedSandboxPreset -match '[\r\n\0]') {
        throw 'SandboxPreset contains invalid control characters.'
    }
    $presetsDir = Join-Path $resolvedGameDir 'media\lua\shared\Sandbox'
    if (Test-Path -LiteralPath $presetsDir) {
        $availablePresets = @(
            Get-ChildItem -LiteralPath $presetsDir -Filter '*.lua' -File -ErrorAction SilentlyContinue |
            Where-Object { $_.BaseName -ne 'SandboxVars' } |
            Select-Object -ExpandProperty BaseName |
            Sort-Object
        )
        if ($availablePresets.Count -gt 0) {
            $matchedPreset = $availablePresets | Where-Object { $_.Equals($trimmedSandboxPreset, [System.StringComparison]::OrdinalIgnoreCase) } | Select-Object -First 1
            if ([string]::IsNullOrWhiteSpace($matchedPreset)) {
                throw ("Unknown -SandboxPreset '{0}'. Available presets: {1}" -f $trimmedSandboxPreset, ($availablePresets -join ', '))
            }
            $trimmedSandboxPreset = $matchedPreset
        }
    }
}

$worldDir = Join-Path $resolvedSandbox 'barricade-world'
if (-not (Test-Path -LiteralPath $worldDir)) {
    New-Item -ItemType Directory -Path $worldDir -Force | Out-Null
}

if ($ResetWorld) {
    $dbFiles = @(Get-ChildItem -LiteralPath $worldDir -Filter 'world.barricadedb*' -File -ErrorAction SilentlyContinue)
    foreach ($file in $dbFiles) {
        Remove-Item -LiteralPath $file.FullName -Force
    }
    Write-Host ("ResetWorld: removed {0} world.barricadedb* file(s) from {1}." -f $dbFiles.Count, $worldDir) -ForegroundColor Yellow
} else {
    $existingDb = Join-Path $worldDir 'world.barricadedb'
    if (Test-Path -LiteralPath $existingDb) {
        Write-Host "Preserving existing world snapshot: $existingDb" -ForegroundColor Cyan
    } else {
        Write-Host "Starting fresh Muldraugh world in: $worldDir" -ForegroundColor Cyan
    }
}

$bindAddr = "127.0.0.1:$Port"
if (Test-UdpPortBound -LocalPort $Port) {
    throw "UDP port $Port is already bound by another process. Stop the existing server or pass -Port <other>."
}

$configPath = Join-Path $worldDir 'barricade.toml'
$tomlContent = @(
    '# Auto-generated by tools/dev/play-barricade.ps1 (isolated sandbox config)'
    ('bind_addr = "{0}"' -f (Escape-TomlString $bindAddr))
    ('save_dir = "{0}"' -f (Escape-TomlString $worldDir))
    ('game_dir = "{0}"' -f (Escape-TomlString $resolvedGameDir))
) -join "`r`n"
Write-Utf8NoBom -Path $configPath -Content ($tomlContent + "`r`n")

$buildProfile = if ($Release) { 'release' } else { 'debug' }
$cargoArgs = @('build', '-p', 'barricade-server')
if ($Release) {
    $cargoArgs += '--release'
}

Write-Host "Building barricade-server ($buildProfile)..." -ForegroundColor Cyan
Push-Location -LiteralPath $repoRoot
try {
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p barricade-server failed with exit code $LASTEXITCODE."
    }
} finally {
    Pop-Location
}

$serverExe = Join-Path $repoRoot ("target\$buildProfile\barricade-server.exe")
if (-not (Test-Path -LiteralPath $serverExe)) {
    throw "Built barricade-server binary not found at '$serverExe'."
}

$psExe = 'powershell.exe'
if ($PSVersionTable.PSEdition -eq 'Core' -and (Get-Command pwsh -ErrorAction SilentlyContinue)) {
    $psExe = (Get-Command pwsh).Source
}

$trimmedAdminUsers = $AdminUsers.Trim()
if ($trimmedAdminUsers -match '[\r\n\0]') {
    throw 'AdminUsers contains invalid control characters.'
}

$zombiesFlag = if ($Zombies) { ' --zombies' } else { '' }
$zombiesLabel = if ($Zombies) { 'enabled (--zombies)' } else { 'disabled (pass -Zombies to enable)' }
$noVehiclesFlag = if ($NoVehicles) { ' --no-vehicles' } else { '' }
$vehiclesLabel = if ($NoVehicles) { 'disabled (--no-vehicles)' } else { 'default (pass -NoVehicles to disable)' }
$adminUsersFlag = if (-not [string]::IsNullOrWhiteSpace($trimmedAdminUsers)) { " --admin-users '$(Escape-PsSingleQuoted $trimmedAdminUsers)'" } else { '' }
$adminUsersLabel = if (-not [string]::IsNullOrWhiteSpace($trimmedAdminUsers)) { $trimmedAdminUsers } else { '(none; pass -AdminUsers <list> to enable)' }
$presetFlag = if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) { " --sandbox-preset '$(Escape-PsSingleQuoted $trimmedSandboxPreset)'" } else { '' }
$presetLabel = if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) { $trimmedSandboxPreset } else { 'Apocalypse (default)' }

$windowTitle = "Barricade barricade-server ($bindAddr) - Ctrl+C to save & stop"
$serverScript = @"
`$Host.UI.RawUI.WindowTitle = '$(Escape-PsSingleQuoted $windowTitle)'
Set-Location -LiteralPath '$(Escape-PsSingleQuoted $repoRoot)'
Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host 'Barricade Rust Server (barricade-server) | Press Ctrl+C to save & stop' -ForegroundColor Cyan
Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host '  Bind Addr   : $(Escape-PsSingleQuoted $bindAddr)'
Write-Host '  Save Dir    : $(Escape-PsSingleQuoted $worldDir)'
Write-Host '  Game Dir    : $(Escape-PsSingleQuoted $resolvedGameDir)'
Write-Host '  Profile     : $(Escape-PsSingleQuoted $buildProfile)'
Write-Host '  Zombies     : $(Escape-PsSingleQuoted $zombiesLabel)'
Write-Host '  Vehicles    : $(Escape-PsSingleQuoted $vehiclesLabel)'
Write-Host '  AdminUsers  : $(Escape-PsSingleQuoted $adminUsersLabel)'
Write-Host '  Preset      : $(Escape-PsSingleQuoted $presetLabel)'
Write-Host ''
& '$(Escape-PsSingleQuoted $serverExe)' --config '$(Escape-PsSingleQuoted $configPath)' --game-dir '$(Escape-PsSingleQuoted $resolvedGameDir)' --log-level '$(Escape-PsSingleQuoted $LogLevel)'$zombiesFlag$noVehiclesFlag$adminUsersFlag$presetFlag
Write-Host ''
Write-Host ("barricade-server exited with code {0}. Close this window or re-run play-barricade.ps1." -f `$LASTEXITCODE) -ForegroundColor Yellow
"@
$encodedCmd = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($serverScript))

Write-Host "Starting barricade-server in a dedicated PowerShell window on UDP $bindAddr..." -ForegroundColor Cyan
$serverProc = Start-Process -FilePath $psExe -ArgumentList "-NoProfile -NoExit -EncodedCommand $encodedCmd" -WorkingDirectory $repoRoot -PassThru

$deadline = (Get-Date).AddSeconds(15)
$portReady = $false
while ((Get-Date) -lt $deadline) {
    if (Test-UdpPortBound -LocalPort $Port) {
        $portReady = $true
        break
    }
    if ($serverProc.HasExited) {
        throw "barricade-server window exited unexpectedly before binding UDP port $Port (exit code $($serverProc.ExitCode))."
    }
    Start-Sleep -Milliseconds 250
}
if (-not $portReady) {
    throw "Timed out after 15s waiting for barricade-server to bind UDP port $Port. Check the barricade-server window for errors."
}
Write-Host "barricade-server is listening on UDP $bindAddr (window PID $($serverProc.Id))." -ForegroundColor Green

$startClientScript = Join-Path $PSScriptRoot 'start-client.ps1'
for ($slot = 1; $slot -le $Players; $slot++) {
    & $startClientScript -Slot $slot -SandboxDir $resolvedSandbox -NoSound:$NoSound
    if ($slot -lt $Players) {
        Start-Sleep -Seconds 1
    }
}

$userHint = if ($Players -eq 2) { 'dev1 (Slot 1) and dev2 (Slot 2)' } else { 'dev1' }
$rerunRelease = if ($Release) { ' -Release' } else { '' }
$rerunZombies = if ($Zombies) { ' -Zombies' } else { '' }
$rerunNoVehicles = if ($NoVehicles) { ' -NoVehicles' } else { '' }
$rerunNoSound = if ($NoSound) { ' -NoSound' } else { '' }
$rerunAdminUsers = if (-not [string]::IsNullOrWhiteSpace($trimmedAdminUsers)) {
    if ($trimmedAdminUsers -match '\s') { " -AdminUsers '$(Escape-PsSingleQuoted $trimmedAdminUsers)'" } else { " -AdminUsers $trimmedAdminUsers" }
} else { '' }
$rerunPreset = if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) {
    if ($trimmedSandboxPreset -match '\s') { " -SandboxPreset '$(Escape-PsSingleQuoted $trimmedSandboxPreset)'" } else { " -SandboxPreset $trimmedSandboxPreset" }
} else { '' }
$rerunPlayers = if ($Players -eq 2) { ' -Players 2' } else { '' }
$rerunPort = if ($Port -ne 16261) { " -Port $Port" } else { '' }
$rerunCmd = ".\tools\dev\play-barricade.ps1$rerunPlayers$rerunPort$rerunRelease$rerunZombies$rerunNoVehicles$rerunNoSound$rerunAdminUsers$rerunPreset"

Write-Host ''
Write-Host '=====================================================================' -ForegroundColor Green
Write-Host 'Barricade One-Click Session Ready (Muldraugh, Zero Mods)' -ForegroundColor Green
Write-Host '=====================================================================' -ForegroundColor Green
Write-Host "  JOIN -> IP: 127.0.0.1 | Port: $Port | Username: $userHint" -ForegroundColor Yellow
Write-Host "  Save -> $worldDir\world.barricadedb"
Write-Host "  Zombies -> $zombiesLabel"
Write-Host "  Vehicles -> $vehiclesLabel"
Write-Host "  AdminUsers -> $adminUsersLabel"
Write-Host "  Preset -> $presetLabel"
Write-Host ''
Write-Host '  Restart Persistence Test / Проверка сохранения после рестарта:' -ForegroundColor Cyan
Write-Host '    1) Open doors or move items in-game.'
Write-Host '       Откройте двери или переложите предметы в игре.'
Write-Host '    2) Press Ctrl+C in the barricade-server window to flush world.barricadedb cleanly.'
Write-Host '       Нажмите Ctrl+C в окне barricade-server, чтобы сохранить world.barricadedb.'
Write-Host "    3) Re-run: $rerunCmd (WITHOUT -ResetWorld) and reconnect!"
Write-Host "       Запустите снова: $rerunCmd (БЕЗ -ResetWorld) и подключитесь заново!"
Write-Host ''
Write-Host "  Fresh world / Новый мир : $rerunCmd -ResetWorld"
Write-Host "  Fast release / Релиз    : .\tools\dev\play-barricade.ps1$rerunPlayers$rerunPort$rerunZombies$rerunNoVehicles$rerunNoSound$rerunAdminUsers$rerunPreset -Release"
Write-Host '=====================================================================' -ForegroundColor Green
