<#
.SYNOPSIS
    Builds Vault Rail's release files into dist\: the portable exe and the MSI installer, named with the version.
.DESCRIPTION
    Reads the version from Cargo.toml, runs the tests (unless -SkipTests), builds the release exe, copies it to
    dist\VaultRail-<version>-portable.exe and builds dist\VaultRail-<version>-setup.msi (WiX 5, per-user) from it.
    Neither file is signed, so SmartScreen can warn on another PC.
    Prints size and SHA-256 of each file. Nothing is committed, tagged or published.
.EXAMPLE
    .\tools\Build-Release.ps1
#>
[CmdletBinding()]
param([switch]$SkipTests)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
# Windows Installer compares three whole numbers; a suffix (0.2.0-beta) has no place there.
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "The MSI needs a plain x.y.z version, not '$version'." }
Write-Host "Vault Rail $version"

Push-Location $root
try {
    if (-not $SkipTests) {
        & $cargo test
        if ($LASTEXITCODE) { throw 'Tests failed.' }
    }
    & $cargo build --release
    if ($LASTEXITCODE) { throw 'Release build failed. Is target\release\vault-rail.exe running? Close it first.' }
    $exe = Join-Path $root 'target\release\vault-rail.exe'

    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force $dist | Out-Null
    $portable = Join-Path $dist "VaultRail-$version-portable.exe"
    Copy-Item $exe $portable -Force

    dotnet build (Join-Path $root 'installer\VaultRail.Installer.wixproj') -c Release -p:Version=$version "-p:ExePath=$exe" -nologo -v:minimal
    if ($LASTEXITCODE) { throw 'Installer build failed.' }
    $msi = Get-ChildItem (Join-Path $root 'installer\bin') -Recurse -Filter "VaultRail-$version-setup.msi" |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $msi) { throw 'The installer was not found after the build.' }
    $setup = Join-Path $dist $msi.Name
    Copy-Item $msi.FullName $setup -Force

    foreach ($f in $portable, $setup) {
        $i = Get-Item $f
        '{0,-32} {1,12:N0} bytes  SHA-256 {2}' -f $i.Name, $i.Length, (Get-FileHash $f).Hash
    }
}
finally {
    Pop-Location
}
