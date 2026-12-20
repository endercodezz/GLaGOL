# Builds both programs into dist/. Needs Rust and Bun; the result needs neither.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null

function Invoke-Step([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program $Arguments failed with exit code $LASTEXITCODE" }
}

Push-Location (Join-Path $root 'login')
try {
    Invoke-Step bun @('install', '--frozen-lockfile')
    Invoke-Step bun @('run', 'build')
} finally { Pop-Location }

Push-Location $root
try { Invoke-Step cargo @('build', '--release', '--locked') } finally { Pop-Location }
Copy-Item (Join-Path $root 'target/release/glagol.exe') $dist
Get-ChildItem $dist -Filter *.exe | Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
