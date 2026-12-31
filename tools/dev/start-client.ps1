<#
.SYNOPSIS
    Launches a clean, isolated vanilla Project Zomboid client (Slot 1 or 2).
.DESCRIPTION
    Starts ProjectZomboid64.exe in -nosteam mode with an isolated -cachedir under
    SandboxDir. When setup-clean-pz.ps1 detected mod JVM injections in the Steam
    install's ProjectZomboid64.json, passes -pzexeconfig pointing to the clean
    vanilla JSON copy inside SandboxDir without touching the Steam install.
    Slot 1 starts at full game volume. Slot 2 and -NoSound use -nosound for this launch.
#>
[CmdletBinding()]
param(
    [ValidateSet(1, 2)][int]$Slot = 1,
    [string]$SandboxDir = '',
    [string]$DirectConnect = '',
    [switch]$NoSound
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

function Quote-NativeArg {
    param([Parameter(Mandatory = $true)][string]$Value)
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

$resolvedSandbox = [System.IO.Path]::GetFullPath($SandboxDir).TrimEnd('\')
$envJsonPath = Join-Path $resolvedSandbox 'env.json'
if (-not (Test-Path -LiteralPath $envJsonPath)) {
    Write-Host "Sandbox metadata not found at $envJsonPath. Running setup-clean-pz.ps1 first..." -ForegroundColor Yellow
    & (Join-Path $PSScriptRoot 'setup-clean-pz.ps1') -SandboxDir $resolvedSandbox
}

$envData = Get-Content -LiteralPath $envJsonPath -Raw | ConvertFrom-Json
$clientDir = [string]$envData.clientDir
$exePath = Join-Path $clientDir 'ProjectZomboid64.exe'
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "ProjectZomboid64.exe not found at '$exePath'. Re-run setup-clean-pz.ps1 with -GameDir."
}

$clientCacheDir = Join-Path $resolvedSandbox ("client-p$Slot")
if (-not (Test-Path -LiteralPath $clientCacheDir)) {
    New-Item -ItemType Directory -Path $clientCacheDir -Force | Out-Null
}

$cleanConfigPath = $null
if ($null -ne $envData.PSObject.Properties['cleanClientConfigPath'] -and -not [string]::IsNullOrWhiteSpace([string]$envData.cleanClientConfigPath)) {
    $candidateConfig = [string]$envData.cleanClientConfigPath
    if (Test-Path -LiteralPath $candidateConfig) {
        $cleanConfigPath = $candidateConfig
    }
}

$rawArgs = New-Object System.Collections.Generic.List[string]
if ($cleanConfigPath) {
    $rawArgs.Add('-pzexeconfig')
    $rawArgs.Add($cleanConfigPath)
}
$rawArgs.Add('-nosteam')
$rawArgs.Add("-cachedir=$clientCacheDir")
if ($NoSound -or $Slot -eq 2) {
    $rawArgs.Add('-nosound')
    $soundLabel = 'muted (-nosound)'
} else {
    # Setup seeds quiet profiles; PZ keeps those levels across launches.
    $optionsPath = Join-Path $clientCacheDir 'options.ini'
    $options = if (Test-Path -LiteralPath $optionsPath) {
        [System.IO.File]::ReadAllText($optionsPath, [System.Text.UTF8Encoding]::new($false, $true))
    } else { '' }
    $updated = $options
    $eol = if ($options.Contains("`r`n")) { "`r`n" } else { "`n" }
    foreach ($key in 'soundVolume', 'musicVolume', 'ambientVolume', 'vehicleEngineVolume', 'jumpScareVolume') {
        $pattern = "(?m)^[ \t]*$key[ \t]*=[^\r\n]*"
        if ($updated -match $pattern) {
            $updated = $updated -replace $pattern, "$key=10"
        } else {
            if ($updated -and -not $updated.EndsWith("`n")) { $updated += $eol }
            $updated += "$key=10$eol"
        }
    }
    if ($updated -cne $options) {
        [System.IO.File]::WriteAllText($optionsPath, $updated)
    }
    $soundLabel = 'full game volume (10/10)'
}
if (-not [string]::IsNullOrWhiteSpace($DirectConnect)) {
    $rawArgs.Add('+connect')
    $rawArgs.Add($DirectConnect)
}

$argLine = ($rawArgs | ForEach-Object { Quote-NativeArg $_ }) -join ' '

Write-Host '=====================================================================' -ForegroundColor Green
Write-Host "Launching Clean Vanilla PZ Client (Slot $Slot) | ZERO MODS" -ForegroundColor Green
Write-Host '=====================================================================' -ForegroundColor Green
Write-Host "  Executable  : $exePath" -ForegroundColor Cyan
Write-Host "  Cache Dir   : $clientCacheDir" -ForegroundColor Cyan
Write-Host "  Sound       : $soundLabel" -ForegroundColor Cyan
if ($cleanConfigPath) {
    Write-Host "  Clean JSON  : $cleanConfigPath (via -pzexeconfig; mod agents bypassed)" -ForegroundColor Cyan
} else {
    Write-Host '  LauncherCfg : stock ProjectZomboid64.json (clean)' -ForegroundColor Cyan
}
if (-not [string]::IsNullOrWhiteSpace($DirectConnect)) {
    Write-Host "  DirectConn  : +connect $DirectConnect" -ForegroundColor Cyan
}

Write-Host ''
Write-Host 'How to connect inside the clean client:' -ForegroundColor Yellow
Write-Host "  1) Record traffic via barricade-proxy : JOIN -> IP 127.0.0.1, Port 16265, any username (e.g. dev$Slot)."
Write-Host "  2) Test Rust barricade-server directly: JOIN -> IP 127.0.0.1, Port 16261, any username (e.g. dev$Slot)."
Write-Host ''

# Prevent inherited JVM agent env vars from leaking into the clean client.
$hadJavaOpts = Test-Path Env:_JAVA_OPTIONS
$oldJavaOpts = if ($hadJavaOpts) { $env:_JAVA_OPTIONS } else { $null }
$hadToolOpts = Test-Path Env:JAVA_TOOL_OPTIONS
$oldToolOpts = if ($hadToolOpts) { $env:JAVA_TOOL_OPTIONS } else { $null }

try {
    Remove-Item Env:_JAVA_OPTIONS -ErrorAction SilentlyContinue
    Remove-Item Env:JAVA_TOOL_OPTIONS -ErrorAction SilentlyContinue
    $proc = Start-Process -FilePath $exePath -ArgumentList $argLine -WorkingDirectory $clientDir -PassThru
    Write-Host ("Started ProjectZomboid64.exe (PID {0})." -f $proc.Id) -ForegroundColor Green
} finally {
    if ($hadJavaOpts) { $env:_JAVA_OPTIONS = $oldJavaOpts }
    if ($hadToolOpts) { $env:JAVA_TOOL_OPTIONS = $oldToolOpts }
}
