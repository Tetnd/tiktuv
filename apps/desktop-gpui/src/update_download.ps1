param(
    [string]$Url,
    [string]$Zip,
    [string]$Dest,
    [string]$Sha
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
try {
    Invoke-WebRequest -Uri $Url -OutFile $Zip -UseBasicParsing -Headers @{ 'User-Agent' = 'Tiktuv-Updater' }
    if ($Sha) {
        if ((Get-FileHash $Zip -Algorithm SHA256).Hash -ne $Sha) { throw 'the download is corrupt (checksum mismatch)' }
    }
    if (Test-Path $Dest) { Remove-Item $Dest -Recurse -Force }
    New-Item -ItemType Directory -Path $Dest | Out-Null
    & (Join-Path $env:SystemRoot 'System32\tar.exe') -xf $Zip -C $Dest
    if ($LASTEXITCODE -ne 0) { throw 'could not unpack the update' }
    $exe = Get-ChildItem $Dest -Filter 'Tiktuv.exe' -Recurse -Depth 2 | Select-Object -First 1
    if (-not $exe) { throw 'the package does not contain Tiktuv.exe' }
    Remove-Item $Zip -Force -ErrorAction SilentlyContinue
    Write-Output ('READY ' + $exe.DirectoryName)
} catch {
    Write-Output ('ERROR ' + $_.Exception.Message)
    exit 1
}
