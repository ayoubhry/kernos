# Télécharge l'image « virt » d'Alpine depuis le site officiel, vérifie sa somme
# SHA-256 et la range dans images\alpine, ou le dossier donné. Kernos y lit directement le noyau.
param([string]$dir = "$PSScriptRoot\..\images\alpine")
# Kernos lit les messages en UTF-8.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$version = '3.25.1'
$sha256 = '898a1dbca84095f8d154feb34c190d2e7d0c158057bf4013b41b666212d57352'
$name = "alpine-virt-$version-x86_64.iso"
$url = "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/$name"

New-Item -ItemType Directory -Force $dir | Out-Null
$iso = Join-Path $dir $name

if (-not (Test-Path $iso)) {
    # L'image ne prend son nom définitif qu'une fois complète et vérifiée.
    $new = "$iso.partiel"
    Write-Host "Téléchargement de $url"
    Invoke-WebRequest $url -OutFile $new -UseBasicParsing
    if ((Get-FileHash $new -Algorithm SHA256).Hash -ne $sha256) {
        Remove-Item $new
        throw 'Somme SHA-256 incorrecte : image abîmée pendant le téléchargement, recommencez.'
    }
    Move-Item $new $iso
}
Write-Host "Alpine est prêt dans $dir."
