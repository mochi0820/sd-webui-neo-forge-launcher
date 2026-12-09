[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateScript({ Test-Path -LiteralPath $_ -PathType Leaf })]
    [string]$ExecutablePath,

    [ValidateRange(1, 300)]
    [int]$TimeoutSeconds = 30
)

$ErrorActionPreference = "Stop"
$serviceName = "NeoForgeRemoteAgent"
$resolvedExe = (Resolve-Path -LiteralPath $ExecutablePath).Path
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)

if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Run this smoke test from an elevated PowerShell terminal."
}

if (-not $IsWindows -and $env:OS -ne "Windows_NT") {
    throw "This smoke test must run on Windows."
}

if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
    throw "A service named '$serviceName' already exists. Refusing to modify an existing installation."
}

$testRoot = Join-Path $env:TEMP "NeoForgeRemoteAgentSmoke-$PID"
$configPath = Join-Path $testRoot "agent.json"
$serviceCreated = $false

function Wait-ServiceState([string]$ExpectedState) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    do {
        $service = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
        if ($null -ne $service -and $service.Status.ToString() -eq $ExpectedState) {
            return
        }
        Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $deadline)

    $actual = if ($null -eq $service) { "NotInstalled" } else { $service.Status }
    throw "Timed out waiting for service state '$ExpectedState'. Current state: '$actual'."
}

try {
    New-Item -ItemType Directory -Path $testRoot -Force | Out-Null

    & $resolvedExe service install --config $configPath
    # Detect a service created even if installation reports a later setup error.
    $serviceCreated = $null -ne (Get-Service -Name $serviceName -ErrorAction SilentlyContinue)
    if ($LASTEXITCODE -ne 0) {
        throw "Service installation failed with exit code $LASTEXITCODE."
    }
    if (-not $serviceCreated) {
        throw "Service installation returned success, but the service was not registered."
    }

    & $resolvedExe service start
    if ($LASTEXITCODE -ne 0) {
        throw "Service start request failed with exit code $LASTEXITCODE."
    }
    Wait-ServiceState "Running"
    Write-Host "[PASS] Service reached Running."

    & $resolvedExe service stop
    if ($LASTEXITCODE -ne 0) {
        throw "Service stop request failed with exit code $LASTEXITCODE."
    }
    Wait-ServiceState "Stopped"
    Write-Host "[PASS] Service reached Stopped."

    & $resolvedExe service uninstall
    if ($LASTEXITCODE -ne 0) {
        throw "Service uninstall failed with exit code $LASTEXITCODE."
    }
    $serviceCreated = $false

    if (-not (Test-Path -LiteralPath $configPath -PathType Leaf)) {
        throw "Configuration file was not preserved after uninstall."
    }
    if (Get-Service -Name $serviceName -ErrorAction SilentlyContinue) {
        throw "Service registration still exists after uninstall."
    }

    Write-Host "[PASS] Service was removed and its configuration was preserved."
    Write-Host "Smoke test completed successfully."
}
finally {
    if ($serviceCreated) {
        $service = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
        if ($null -ne $service) {
            if ($service.Status -ne "Stopped") {
                Stop-Service -Name $serviceName -Force -ErrorAction SilentlyContinue
                try { Wait-ServiceState "Stopped" } catch { Write-Warning $_ }
            }

            & $resolvedExe service uninstall
            if ($LASTEXITCODE -ne 0) {
                Write-Warning "Automatic cleanup failed. Inspect service '$serviceName' manually."
            }
        }
    }
}
