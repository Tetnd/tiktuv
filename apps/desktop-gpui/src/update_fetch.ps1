$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
try {
    $r = Invoke-RestMethod -Uri 'https://api.github.com/repos/Tetnd/tiktuv/releases/latest' `
        -Headers @{ 'User-Agent' = 'Tiktuv-Updater' } -TimeoutSec 20
    $a = $r.assets | Where-Object { $_.name -like '*.zip' } | Select-Object -First 1
    if (-not $a) { throw 'the latest release has no downloadable package' }
    @{ tag = $r.tag_name; url = $a.browser_download_url; size = $a.size; digest = $a.digest } |
        ConvertTo-Json -Compress
} catch {
    Write-Output ('ERROR ' + $_.Exception.Message)
    exit 1
}
