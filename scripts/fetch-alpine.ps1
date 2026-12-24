# Télécharge l'image « virt » d'Alpine depuis le site officiel, vérifie sa somme
# SHA-256 et en extrait le noyau et l'initramfs dans images\alpine.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$version = '3.25.1'
$sha256 = '898a1dbca84095f8d154feb34c190d2e7d0c158057bf4013b41b666212d57352'
$name = "alpine-virt-$version-x86_64.iso"
$url = "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/$name"

$dir = Join-Path $PSScriptRoot '..\images\alpine'
New-Item -ItemType Directory -Force $dir | Out-Null
$iso = Join-Path $dir $name

if (-not (Test-Path $iso)) {
    Write-Host "Téléchargement de $url"
    Invoke-WebRequest $url -OutFile $iso -UseBasicParsing
}
if ((Get-FileHash $iso -Algorithm SHA256).Hash -ne $sha256) {
    throw "Somme SHA-256 incorrecte pour $iso : supprimez ce fichier et recommencez."
}

# Le tar de Windows (bsdtar) sait lire les images ISO.
& "$env:SystemRoot\System32\tar.exe" -xf $iso -C $dir --strip-components 1 boot/vmlinuz-virt boot/initramfs-virt
if ($LASTEXITCODE -ne 0) { throw "Extraction de $iso impossible." }
Write-Host 'Alpine est prêt dans images\alpine.'
