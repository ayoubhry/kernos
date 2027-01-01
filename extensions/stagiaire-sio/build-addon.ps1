# Compile Stagiaire SIO et prépare le dossier à importer dans Kernos :
# dist\stagiaire-sio, à la racine du projet.
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot)
$target = Join-Path $root 'target\extensions'
$package = Join-Path $root 'dist\stagiaire-sio'

cargo build --release --locked --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --target-dir $target
if ($LASTEXITCODE -ne 0) { throw 'La compilation a échoué.' }

$null = New-Item -ItemType Directory -Force $package
# Sous un autre nom ici, pour ne pas importer par erreur ce dossier, qui n'a pas le programme.
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'addon.modele') (Join-Path $package 'addon.toml') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'icone.svg') $package -Force
Copy-Item -LiteralPath (Join-Path $root 'LICENSE') (Join-Path $package 'LICENCE.txt') -Force
Copy-Item -LiteralPath (Join-Path $target 'release\stagiaire-sio.exe') $package -Force
Write-Host "Extension prête à importer : $(Join-Path $package 'addon.toml')"
