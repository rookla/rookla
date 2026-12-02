# Writes this machine's LAN address to .env as ROOKLA_DEV_LAN_IP, so the
# dev LiveKit announces it for media (Firefox ignores 127.0.0.1).
# Usage: docker\dev-lan-ip.ps1 [address]; then `docker compose up -d livekit`.
param([string]$Address)
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
if (-not $Address) {
    # The interface of the default route (skips WSL/Hyper-V adapters).
    $route = Get-NetRoute -DestinationPrefix "0.0.0.0/0" | Sort-Object RouteMetric, InterfaceMetric | Select-Object -First 1
    if ($route) {
        $Address = (Get-NetIPAddress -InterfaceIndex $route.ifIndex -AddressFamily IPv4 | Select-Object -First 1).IPAddress
    }
}
if (-not $Address) {
    Write-Error "Could not find the LAN address; pass it as an argument."
}

$envFile = Join-Path $root ".env"
$lines = @()
if (Test-Path $envFile) {
    $lines = @(Get-Content $envFile | Where-Object { $_ -notmatch '^ROOKLA_DEV_LAN_IP=' })
}
$lines += "ROOKLA_DEV_LAN_IP=$Address"
[System.IO.File]::WriteAllLines($envFile, [string[]]$lines)
Write-Output "ROOKLA_DEV_LAN_IP=$Address written to .env; restart LiveKit: docker compose up -d livekit"
