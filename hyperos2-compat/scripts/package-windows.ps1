# Build the standalone HyperOS 2 x64 release and its checksum sidecar.
[CmdletBinding()]
param(
    [string]$OutputRoot = 'C:\mcl-windows-target',
    [string]$Destination = (Join-Path $PSScriptRoot '..\dist')
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$OutputRoot = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputRoot)
$Destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw 'Use a Windows x64 build host.' }

Push-Location $root
try {
    & .\apps\desktop-gpui\build.ps1 -Release -Arch x86_64 -OutputRoot $OutputRoot
    if ($LASTEXITCODE -ne 0) { throw "Build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}

$name = 'MiConnectLite-hyperOS2_Windows.exe'
$source = Get-Item -LiteralPath (Join-Path $OutputRoot 'release\MiConnectLite.exe')
if ($source.Length -lt 1MB -or $source.VersionInfo.OriginalFilename -cne $name) {
    throw 'Expected the HyperOS 2 Compatibility Edition executable.'
}
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
$asset = Join-Path $Destination $name
Copy-Item -LiteralPath $source.FullName -Destination $asset -Force
$hash = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -LiteralPath "$asset.sha256" -Value "$hash  $name" -Encoding ascii
Write-Host "Windows x64 release artifact: $asset"
