# Collects the licences of everything that is inside the programs.
param([Parameter(Mandatory)][string]$Folder)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
New-Item -ItemType Directory -Force $Folder | Out-Null
Copy-Item (Join-Path $root 'LICENSES/*') $Folder
Copy-Item (Join-Path $root 'login/third_party/openai-siwc-local/LICENSE') (Join-Path $Folder 'openai-siwc-local.txt')

$out = [System.Text.StringBuilder]::new()
function Add-Package([string]$Title, [string]$Path) {
    [void]$out.AppendLine("==== $Title ====")
    Get-ChildItem $Path -File | Where-Object Name -match '^(licen[cs]e|copying|notice|copyright|unlicense)' | Sort-Object Name |
        ForEach-Object { [void]$out.AppendLine([IO.File]::ReadAllText($_.FullName)) }
}

$target = 'x86_64-pc-windows-msvc'
$used = cargo tree -p glagol -e normal --target $target --prefix none --locked -f '{p}' |
    ForEach-Object { ($_ -split ' ')[0..1] -join ' ' } | Sort-Object -Unique
if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
$packages = (cargo metadata --format-version 1 --locked --filter-platform $target | ConvertFrom-Json).packages
foreach ($package in $packages | Sort-Object name, version) {
    if ($package.name -ne 'glagol' -and $used -contains "$($package.name) v$($package.version)") {
        Add-Package "$($package.name) $($package.version), $($package.license), $($package.repository)" (Split-Path $package.manifest_path)
    }
}

# The packages that the login program really contains, with everything they need.
$modules = Join-Path $root 'login/node_modules'
$queue = [System.Collections.Generic.Queue[string]]::new()
$seen = @{}
(Get-Content (Join-Path $root 'login/package.json') -Raw | ConvertFrom-Json).dependencies.PSObject.Properties.Name | ForEach-Object { $queue.Enqueue($_) }
while ($queue.Count) {
    $name = $queue.Dequeue()
    if ($seen[$name]) { continue }
    $seen[$name] = $true
    $path = Join-Path $modules $name
    $package = Get-Content (Join-Path $path 'package.json') -Raw | ConvertFrom-Json
    Add-Package "$name $($package.version), $($package.license)" $path
    # An empty list still gives one empty name.
    $package.dependencies.PSObject.Properties.Name | Where-Object { $_ } | ForEach-Object { $queue.Enqueue($_) }
}
[void]$out.AppendLine("==== Bun $(bun --version), https://github.com/oven-sh/bun/blob/main/LICENSE.md ====")
[IO.File]::WriteAllText((Join-Path $Folder 'third-party.txt'), $out.ToString())
