# Télécharge le firmware UEFI (EDK2, variante Cloud Hypervisor, licence
# BSD-2-Clause-Patent) et vérifie sa somme SHA-256.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$version = 'ch-97eeb7b09'
$sha256 = 'dc2fc8f0e43b96712d9fccc52a3a590769606412b3e1bc911d217addd3bef624'
$url = "https://github.com/cloud-hypervisor/edk2/releases/download/$version/CLOUDHV.fd"

$dir = Join-Path $PSScriptRoot '..\images\firmware'
New-Item -ItemType Directory -Force $dir | Out-Null
$firmware = Join-Path $dir 'CLOUDHV.fd'

if (-not (Test-Path $firmware)) {
    Write-Host "Téléchargement de $url"
    [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
    Invoke-WebRequest $url -OutFile $firmware -UseBasicParsing
}
if ((Get-FileHash $firmware -Algorithm SHA256).Hash -ne $sha256) {
    throw "Somme SHA-256 incorrecte pour $firmware : supprimez ce fichier et recommencez."
}
Write-Host 'Le firmware UEFI est prêt dans images\firmware.'
