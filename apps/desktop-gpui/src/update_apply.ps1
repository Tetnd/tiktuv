param(
    [string]$AppDir,
    [string]$NewRoot,
    [int]$ProcId,
    [string]$Staging
)
# Swaps the program files of an installed Tiktuv for the downloaded ones.
# Only the names listed in $items are ever touched: data\ and models\ (the
# user's transcripts, settings and speech model) are never read or moved.
$ErrorActionPreference = 'Stop'
$dataDir = Join-Path $AppDir 'data'
$failNote = Join-Path $dataDir 'update-failed.txt'

function Write-Log([string]$m) {
    try {
        New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
        Add-Content -Path (Join-Path $dataDir 'update.log') -Value ('{0} {1}' -f (Get-Date -Format s), $m)
    } catch {}
}

function Invoke-Retry([scriptblock]$action) {
    for ($i = 1; $i -le 8; $i++) {
        try { & $action; return } catch {
            if ($i -eq 8) { throw }
            Start-Sleep -Milliseconds 700
        }
    }
}

# 1. wait for the app (and its engine) to be gone
for ($i = 0; $i -lt 120; $i++) {
    if (-not (Get-Process -Id $ProcId -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 500
}
$engineDir = Join-Path $AppDir 'engine'
Get-Process -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith($engineDir, [StringComparison]::OrdinalIgnoreCase) } |
    Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1

# 2. swap, keeping the old copy so a failure can be undone
$items = 'engine', 'tools', 'Tiktuv.exe', 'README.txt'
$swapped = @()
try {
    foreach ($name in $items) {
        $new = Join-Path $NewRoot $name
        if (-not (Test-Path $new)) { continue }
        $cur = Join-Path $AppDir $name
        $old = $cur + '.old'
        if (Test-Path $old) { Invoke-Retry { Remove-Item $old -Recurse -Force } }
        if (Test-Path $cur) {
            Invoke-Retry { Rename-Item -LiteralPath $cur -NewName ($name + '.old') }
        }
        $swapped += $name
        Invoke-Retry { Move-Item -LiteralPath $new -Destination $cur }
    }
} catch {
    Write-Log ('update failed: ' + $_.Exception.Message)
    foreach ($name in $swapped) {
        $cur = Join-Path $AppDir $name
        $old = $cur + '.old'
        if (Test-Path $old) {
            if (Test-Path $cur) { Remove-Item $cur -Recurse -Force -ErrorAction SilentlyContinue }
            Rename-Item -LiteralPath $old -NewName $name -ErrorAction SilentlyContinue
        }
    }
    try {
        New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
        Set-Content -Path $failNote -Value $_.Exception.Message
    } catch {}
    Start-Process -FilePath (Join-Path $AppDir 'Tiktuv.exe') -WorkingDirectory $AppDir
    exit 1
}

# 3. start the new version, then tidy up
Start-Process -FilePath (Join-Path $AppDir 'Tiktuv.exe') -WorkingDirectory $AppDir
Write-Log 'update installed'
foreach ($name in $items) {
    $old = (Join-Path $AppDir $name) + '.old'
    if (Test-Path $old) { Remove-Item $old -Recurse -Force -ErrorAction SilentlyContinue }
}
if (Test-Path $Staging) { Remove-Item $Staging -Recurse -Force -ErrorAction SilentlyContinue }
