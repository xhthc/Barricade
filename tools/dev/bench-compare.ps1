<#
.SYNOPSIS
    Compares cold boot time, steady idle memory, and binary size between Barricade (Rust)
    and the stock Project Zomboid Build 42.23.0 Java dedicated server.
.DESCRIPTION
    Launches each server sequentially with a fresh temporary save/cache directory, waits for its
    ready log line, holds steady idle for -IdleSecs, records PrivateMemorySize64, WorkingSet64,
    and PeakWorkingSet64, terminates the process cleanly, and deletes all temporary directories.
    Measures cold boot and idle footprint only, not active-player simulation load.
#>
[CmdletBinding()]
param(
    [string]$GameDir = '',
    [string]$JavaServerDir = '',
    [ValidateRange(0, 600)][int]$IdleSecs = 30,
    [ValidateRange(1, 65535)][int]$Port = 16261,
    [ValidateRange(1, 64)][int]$JavaRamGb = 4,
    [ValidateRange(10, 600)][int]$JavaTimeoutSecs = 180,
    [ValidateRange(5, 120)][int]$RustTimeoutSecs = 30,
    [string]$BarricadeExe = '',
    [switch]$Json
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($GameDir)) {
    $GameDir = [string]$env:PZ_GAME_DIR
}
if ([string]::IsNullOrWhiteSpace($JavaServerDir)) {
    $JavaServerDir = [string]$env:PZ_SERVER_DIR
}
if ([string]::IsNullOrWhiteSpace($GameDir) -or -not (Test-Path -LiteralPath $GameDir)) {
    throw 'Provide a valid -GameDir or set PZ_GAME_DIR to your Project Zomboid installation.'
}
if ([string]::IsNullOrWhiteSpace($JavaServerDir) -or -not (Test-Path -LiteralPath $JavaServerDir)) {
    throw 'Provide a valid -JavaServerDir or set PZ_SERVER_DIR to your Project Zomboid Dedicated Server installation.'
}

$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..')).TrimEnd('\')
if ([string]::IsNullOrWhiteSpace($BarricadeExe)) {
    $BarricadeExe = Join-Path $repoRoot 'target\release\barricade-server.exe'
}
$resolvedGameDir = [System.IO.Path]::GetFullPath($GameDir).TrimEnd('\')
$resolvedJavaDir = [System.IO.Path]::GetFullPath($JavaServerDir).TrimEnd('\')
$resolvedRustExe = [System.IO.Path]::GetFullPath($BarricadeExe)

if (-not (Test-Path -LiteralPath $resolvedRustExe)) {
    throw "Barricade release binary not found at '$resolvedRustExe'. Build it with: cargo build --release --locked -p barricade-server"
}
$javaExe = Join-Path $resolvedJavaDir 'jre64\bin\java.exe'
$javaJar = Join-Path $resolvedJavaDir 'java\projectzomboid.jar'
if (-not (Test-Path -LiteralPath $javaExe) -or -not (Test-Path -LiteralPath $javaJar)) {
    throw "Could not locate jre64\bin\java.exe and java\projectzomboid.jar under '$resolvedJavaDir'."
}

function Format-QuotedArg {
    param([Parameter(Mandatory = $true)][string]$Value)
    if ($Value -notmatch '[\s"]') {
        return $Value
    }
    return '"' + ($Value -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
}

function Join-CommandLineArgs {
    param([Parameter(Mandatory = $true)][string[]]$Items)
    return (($Items | ForEach-Object { Format-QuotedArg $_ }) -join ' ')
}

function Read-SharedText {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        return ''
    }
    $stream = $null
    $reader = $null
    try {
        $stream = New-Object System.IO.FileStream(
            $Path,
            [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read,
            [System.IO.FileShare]::ReadWrite
        )
        $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8, $true)
        return $reader.ReadToEnd()
    } catch {
        return ''
    } finally {
        if ($null -ne $reader) { $reader.Dispose() }
        if ($null -ne $stream) { $stream.Dispose() }
    }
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

function Stop-ProcessCleanly {
    param([System.Diagnostics.Process]$Process)
    if ($null -eq $Process) {
        return
    }
    try {
        if (-not $Process.HasExited) {
            Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
            [void]$Process.WaitForExit(10000)
        }
    } catch {
        # Best effort teardown during finally.
    }
}

function Remove-TempDirSafe {
    param([string]$Path)
    if ([string]::IsNullOrWhiteSpace($Path) -or -not (Test-Path -LiteralPath $Path)) {
        return
    }
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        try {
            Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction Stop
            return
        } catch {
            Start-Sleep -Milliseconds 300
        }
    }
    Write-Warning "Could not fully remove temporary directory: $Path"
}

function ConvertTo-MiB {
    param([long]$Bytes)
    return [Math]::Round($Bytes / 1048576.0, 2)
}

function Measure-BarricadeIdle {
    if (Test-UdpPortBound -LocalPort $Port) {
        throw "UDP port $Port is already bound before starting barricade-server."
    }
    $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("barricade-bench-rust-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
    $stdoutPath = Join-Path $tmpDir 'stdout.log'
    $stderrPath = Join-Path $tmpDir 'stderr.log'
    $proc = $null
    try {
        $argStr = Join-CommandLineArgs @(
            '--bind', "127.0.0.1:$Port",
            '--game-dir', $resolvedGameDir,
            '--save-dir', $tmpDir,
            '--log-level', 'info'
        )
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $proc = Start-Process -FilePath $resolvedRustExe `
            -ArgumentList $argStr `
            -WorkingDirectory $repoRoot `
            -RedirectStandardOutput $stdoutPath `
            -RedirectStandardError $stderrPath `
            -NoNewWindow `
            -PassThru

        $ready = $false
        $deadline = $sw.Elapsed.TotalSeconds + $RustTimeoutSecs
        while ($sw.Elapsed.TotalSeconds -lt $deadline) {
            $combined = (Read-SharedText $stdoutPath) + "`n" + (Read-SharedText $stderrPath)
            if ($combined -match 'barricade-server listening on UDP') {
                $sw.Stop()
                $ready = $true
                break
            }
            if ($proc.HasExited) {
                throw "barricade-server exited early (code $($proc.ExitCode)): $combined"
            }
            Start-Sleep -Milliseconds 25
        }
        if (-not $ready) {
            throw "Timed out after ${RustTimeoutSecs}s waiting for barricade-server ready log."
        }
        $bootMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)

        $idleEnd = (Get-Date).AddSeconds($IdleSecs)
        while ((Get-Date) -lt $idleEnd) {
            if ($proc.HasExited) {
                throw "barricade-server exited during idle window (code $($proc.ExitCode))."
            }
            Start-Sleep -Milliseconds 500
        }

        $proc.Refresh()
        $binBytes = (Get-Item -LiteralPath $resolvedRustExe).Length
        return [ordered]@{
            server = 'barricade-server (Rust --release)'
            boot_ms = $bootMs
            boot_s = [Math]::Round($bootMs / 1000.0, 3)
            idle_secs = $IdleSecs
            private_bytes = $proc.PrivateMemorySize64
            private_mib = ConvertTo-MiB $proc.PrivateMemorySize64
            working_set_bytes = $proc.WorkingSet64
            working_set_mib = ConvertTo-MiB $proc.WorkingSet64
            peak_ws_bytes = $proc.PeakWorkingSet64
            peak_ws_mib = ConvertTo-MiB $proc.PeakWorkingSet64
            binary_bytes = $binBytes
            binary_mib = ConvertTo-MiB $binBytes
            notes = 'Loaded full Build 42.23.0 --game-dir catalogs and fresh temp --save-dir.'
        }
    } finally {
        Stop-ProcessCleanly -Process $proc
        Remove-TempDirSafe -Path $tmpDir
    }
}

function Measure-JavaIdle {
    if (Test-UdpPortBound -LocalPort $Port) {
        throw "UDP port $Port is already bound before starting stock Java server."
    }
    $tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("barricade-bench-java-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
    $stdoutPath = Join-Path $tmpDir 'stdout.log'
    $stderrPath = Join-Path $tmpDir 'stderr.log'
    $xmsGb = [Math]::Min(2, $JavaRamGb)

    $hadJavaOpts = Test-Path Env:_JAVA_OPTIONS
    $oldJavaOpts = if ($hadJavaOpts) { $env:_JAVA_OPTIONS } else { $null }
    $hadToolOpts = Test-Path Env:JAVA_TOOL_OPTIONS
    $oldToolOpts = if ($hadToolOpts) { $env:JAVA_TOOL_OPTIONS } else { $null }
    $proc = $null

    try {
        Remove-Item Env:_JAVA_OPTIONS -ErrorAction SilentlyContinue
        Remove-Item Env:JAVA_TOOL_OPTIONS -ErrorAction SilentlyContinue

        $argList = @(
            '-Djava.awt.headless=true',
            '--enable-native-access=ALL-UNNAMED',
            '--add-exports=java.base/jdk.internal.misc=ALL-UNNAMED',
            '-Dzomboid.steam=0',
            '-Dzomboid.znetlog=1',
            '-XX:+UseZGC',
            '-XX:-CreateCoredumpOnCrash',
            '-XX:-OmitStackTraceInFastThrow',
            "-Xms${xmsGb}g",
            "-Xmx${JavaRamGb}g",
            '-Djava.library.path=natives/',
            '-cp', 'java/;java/projectzomboid.jar',
            'zombie.network.GameServer',
            '-statistic', '0',
            '-nosteam',
            "-cachedir=$tmpDir",
            '-servername=benchref',
            '-adminusername', 'admin',
            '-adminpassword', 'benchdev',
            '-ip', '127.0.0.1'
        )
        if ($Port -ne 16261) {
            $argList += @('-port', "$Port")
        }
        $argStr = Join-CommandLineArgs $argList

        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $proc = Start-Process -FilePath $javaExe `
            -ArgumentList $argStr `
            -WorkingDirectory $resolvedJavaDir `
            -RedirectStandardOutput $stdoutPath `
            -RedirectStandardError $stderrPath `
            -NoNewWindow `
            -PassThru

        $ready = $false
        $versionLine = ''
        $deadline = $sw.Elapsed.TotalSeconds + $JavaTimeoutSecs
        while ($sw.Elapsed.TotalSeconds -lt $deadline) {
            $combined = (Read-SharedText $stdoutPath) + "`n" + (Read-SharedText $stderrPath)
            $logDir = Join-Path $tmpDir 'Logs'
            if (Test-Path -LiteralPath $logDir) {
                $debugLogs = Get-ChildItem -LiteralPath $logDir -Filter '*DebugLog-server.txt' -File -ErrorAction SilentlyContinue
                foreach ($dl in $debugLogs) {
                    $combined += "`n" + (Read-SharedText $dl.FullName)
                }
            }
            if ([string]::IsNullOrWhiteSpace($versionLine) -and $combined -match 'version=([^\r\n]+)') {
                $versionLine = $matches[1].Trim()
            }
            if ($combined -match 'SERVER STARTED') {
                $sw.Stop()
                $ready = $true
                break
            }
            if ($proc.HasExited) {
                throw "Stock Java server exited early (code $($proc.ExitCode)). Tail: $($combined.Substring([Math]::Max(0, $combined.Length - 1000)))"
            }
            Start-Sleep -Milliseconds 250
        }
        if (-not $ready) {
            throw "Timed out after ${JavaTimeoutSecs}s waiting for 'SERVER STARTED' from stock Java server."
        }
        $bootMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)

        $idleEnd = (Get-Date).AddSeconds($IdleSecs)
        while ((Get-Date) -lt $idleEnd) {
            if ($proc.HasExited) {
                throw "Stock Java server exited during idle window (code $($proc.ExitCode))."
            }
            Start-Sleep -Milliseconds 1000
        }

        $proc.Refresh()
        return [ordered]@{
            server = "Stock Java Dedicated Server ($versionLine)"
            boot_ms = $bootMs
            boot_s = [Math]::Round($bootMs / 1000.0, 3)
            idle_secs = $IdleSecs
            private_bytes = $proc.PrivateMemorySize64
            private_mib = ConvertTo-MiB $proc.PrivateMemorySize64
            working_set_bytes = $proc.WorkingSet64
            working_set_mib = ConvertTo-MiB $proc.WorkingSet64
            peak_ws_bytes = $proc.PeakWorkingSet64
            peak_ws_mib = ConvertTo-MiB $proc.PeakWorkingSet64
            jvm_flags = "-XX:+UseZGC -Xms${xmsGb}g -Xmx${JavaRamGb}g -nosteam -servername=benchref"
            notes = 'ZGC multi-maps heap views on Windows, inflating Working Set; compare PrivateMemorySize64.'
        }
    } finally {
        Stop-ProcessCleanly -Process $proc
        if ($hadJavaOpts) { $env:_JAVA_OPTIONS = $oldJavaOpts }
        if ($hadToolOpts) { $env:JAVA_TOOL_OPTIONS = $oldToolOpts }
        Remove-TempDirSafe -Path $tmpDir
    }
}

$rustResult = Measure-BarricadeIdle
$javaResult = Measure-JavaIdle

$report = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString('o')
    idle_secs = $IdleSecs
    barricade = $rustResult
    stock_java = $javaResult
}

if ($Json) {
    $report | ConvertTo-Json -Depth 4
} else {
    Write-Host ''
    Write-Host '=== Cold Boot & Steady Idle Comparison ===' -ForegroundColor Cyan
    Write-Host ("{0,-42} {1,10} {2,14} {3,14} {4,14}" -f 'Server', 'Boot', 'Private (MiB)', 'WS (MiB)', 'Peak WS (MiB)')
    Write-Host ('-' * 98)
    Write-Host ("{0,-42} {1,7} ms {2,14} {3,14} {4,14}" -f 'barricade-server (Rust --release)', $rustResult.boot_ms, $rustResult.private_mib, $rustResult.working_set_mib, $rustResult.peak_ws_mib)
    Write-Host ("{0,-42} {1,8} s {2,14} {3,14} {4,14}" -f 'Stock Java Dedicated Server', $javaResult.boot_s, $javaResult.private_mib, $javaResult.working_set_mib, $javaResult.peak_ws_mib)
    Write-Host ''
    Write-Host ("Barricade binary size : {0} MiB ({1} bytes)" -f $rustResult.binary_mib, $rustResult.binary_bytes)
    Write-Host ("Java JVM flags        : {0}" -f $javaResult.jvm_flags)
    Write-Host ("Steady idle window    : {0} s" -f $IdleSecs)
    Write-Host ("Note: {0}" -f $javaResult.notes)
}
