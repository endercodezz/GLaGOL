# Builds the programs into dist/. Needs Rust and Bun; the result needs neither.
# With -Installer also makes the installer in dist/release; that needs the .NET SDK.
param([switch]$Installer)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'dist'
$app = Join-Path $dist 'app'

function Invoke-Step([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program $Arguments failed with exit code $LASTEXITCODE" }
}

# Only what this script made: files from an old build must not get into the new one.
foreach ($old in $app, (Join-Path $dist 'release')) {
    if (Test-Path $old) { Remove-Item $old -Recurse -Force }
}
New-Item -ItemType Directory -Force $app | Out-Null

Push-Location (Join-Path $root 'login')
try {
    Invoke-Step bun @('install', '--frozen-lockfile')
    Invoke-Step bun @('run', 'build')
} finally { Pop-Location }

Push-Location $root
try {
    Invoke-Step cargo @('build', '--release', '--locked')
    $version = ((cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json).packages | Where-Object name -eq 'glagol').version
    Copy-Item 'target/release/glagol.exe', 'target/release/glagol-cli.exe', 'LICENSE' $app
    & (Join-Path $PSScriptRoot 'licenses.ps1') -Folder (Join-Path $app 'licenses')

    if ($Installer) {
        $icon = Get-ChildItem 'target/release/build/glagol-*/out/glagol.ico' | Sort-Object LastWriteTime | Select-Object -Last 1
        Invoke-Step dotnet @('tool', 'restore')
        # ONNX Runtime needs the Visual C++ runtime. The installer adds it when it is missing.
        Invoke-Step dotnet @('vpk', 'pack', '--packId', 'GLaGOL', '--packTitle', 'GLaGOL', '--packAuthors', 'GLaGOL',
            '--packVersion', $version, '--packDir', $app, '--mainExe', 'glagol.exe', '--icon', $icon.FullName,
            '--framework', 'vcredist143-x64', '--outputDir', (Join-Path $dist 'release'))
        Push-Location (Join-Path $dist 'release')
        try {
            $sums = Get-ChildItem -File | Get-FileHash -Algorithm SHA256 |
                ForEach-Object { "$($_.Hash.ToLower())  $(Split-Path $_.Path -Leaf)`n" }
            # sha256sum takes a Windows line end for a part of the name.
            [IO.File]::WriteAllText((Join-Path $PWD 'SHA256SUMS.txt'), -join $sums)
        } finally { Pop-Location }
    }
} finally { Pop-Location }

Get-ChildItem $dist -Recurse -File -Include *.exe, *.zip, *.nupkg |
    Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } }
