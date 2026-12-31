<#
.SYNOPSIS
    Starts the Rust barricade-server from the repository root with automatic PZ 42.23 GameDir detection.
.DESCRIPTION
    Builds and runs barricade-server with configurable bind address, tracing filter, and optional
    --game-dir auto-loaded from <SandboxDir>\env.json (created by setup-clean-pz.ps1).
#>
[CmdletBinding()]
param(
    [string]$Bind = '127.0.0.1:16261',
    [string]$LogLevel = 'info,barricade_server=debug,barricade_raknet=debug',
    [string]$SandboxDir = '',
    [string]$GameDir = '',
    [switch]$NoGameDir,
    [switch]$Zombies,
    [switch]$NoVehicles,
    [string]$AdminUsers = '',
    [string]$SandboxPreset = ''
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

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found in PATH. Install Rust or open a shell with cargo available.'
}

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')
$resolvedSandbox = [System.IO.Path]::GetFullPath($SandboxDir).TrimEnd('\')
$envJsonPath = Join-Path $resolvedSandbox 'env.json'

$resolvedGameDir = ''
if (-not $NoGameDir) {
    if (-not [string]::IsNullOrWhiteSpace($GameDir)) {
        $resolvedGameDir = [System.IO.Path]::GetFullPath($GameDir).TrimEnd('\')
    } elseif (Test-Path -LiteralPath $envJsonPath) {
        $envData = Get-Content -LiteralPath $envJsonPath -Raw | ConvertFrom-Json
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
    }
}

$joinHost = '127.0.0.1'
$joinPort = '16261'
$lastColon = $Bind.LastIndexOf(':')
if ($lastColon -gt 0 -and $lastColon -lt ($Bind.Length - 1)) {
    $joinHost = $Bind.Substring(0, $lastColon).Trim('[', ']')
    $joinPort = $Bind.Substring($lastColon + 1)
}
if ($joinHost -eq '0.0.0.0' -or $joinHost -eq '::') {
    $joinHost = '127.0.0.1'
}

$trimmedSandboxPreset = $SandboxPreset.Trim()
if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) {
    if ($trimmedSandboxPreset -match '[\r\n\0]') {
        throw 'SandboxPreset contains invalid control characters.'
    }
    if (-not [string]::IsNullOrWhiteSpace($resolvedGameDir)) {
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
}

$trimmedAdminUsers = $AdminUsers.Trim()
if ($trimmedAdminUsers -match '[\r\n\0]') {
    throw 'AdminUsers contains invalid control characters.'
}

$cargoArgs = @(
    'run', '-p', 'barricade-server', '--',
    '--bind', $Bind,
    '--log-level', $LogLevel
)
if (-not [string]::IsNullOrWhiteSpace($resolvedGameDir)) {
    $cargoArgs += @('--game-dir', $resolvedGameDir)
}
if ($Zombies) {
    $cargoArgs += '--zombies'
}
if ($NoVehicles) {
    $cargoArgs += '--no-vehicles'
}
if (-not [string]::IsNullOrWhiteSpace($trimmedAdminUsers)) {
    $cargoArgs += @('--admin-users', $trimmedAdminUsers)
}
if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) {
    $cargoArgs += @('--sandbox-preset', $trimmedSandboxPreset)
}

Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host 'Barricade Rust Server (barricade-server)' -ForegroundColor Cyan
Write-Host '=====================================================================' -ForegroundColor Cyan
Write-Host "  Bind Addr  : $Bind"
Write-Host "  Log Level  : $LogLevel"
Write-Host ("  Game Dir   : {0}" -f $(if ($NoGameDir) { '(disabled via -NoGameDir)' } elseif ($resolvedGameDir) { $resolvedGameDir } else { '(not detected; run setup-clean-pz.ps1 or pass -GameDir)' }))
Write-Host ("  Zombies    : {0}" -f $(if ($Zombies) { 'enabled (--zombies)' } else { 'disabled (pass -Zombies to enable)' }))
Write-Host ("  Vehicles   : {0}" -f $(if ($NoVehicles) { 'disabled (--no-vehicles)' } else { 'default (pass -NoVehicles to disable)' }))
Write-Host ("  AdminUsers : {0}" -f $(if (-not [string]::IsNullOrWhiteSpace($trimmedAdminUsers)) { $trimmedAdminUsers } else { '(none; pass -AdminUsers <list> to enable)' }))
Write-Host ("  Preset     : {0}" -f $(if (-not [string]::IsNullOrWhiteSpace($trimmedSandboxPreset)) { $trimmedSandboxPreset } else { 'Apocalypse (default)' }))
Write-Host "  Join Steps : Clean PZ client -> JOIN -> IP $joinHost, Port $joinPort (Direct/UDP Port $joinPort)." -ForegroundColor Yellow
Write-Host '               Launch clients with .\tools\dev\start-client.ps1 -Slot 1 (and -Slot 2). Press Ctrl+C to stop.' -ForegroundColor Yellow
Write-Host ''

Push-Location -LiteralPath $repoRoot
try {
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
} finally {
    Pop-Location
}
