# Télécharge le firmware UEFI (EDK2, variante Cloud Hypervisor, licence
# BSD-2-Clause-Patent) et vérifie sa somme SHA-256.
param([string]$dir = "$PSScriptRoot\..\images\firmware")
# Kernos lit les messages en UTF-8.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$version = 'ch-97eeb7b09'
$sha256 = 'dc2fc8f0e43b96712d9fccc52a3a590769606412b3e1bc911d217addd3bef624'
$url = "https://github.com/cloud-hypervisor/edk2/releases/download/$version/CLOUDHV.fd"

New-Item -ItemType Directory -Force $dir | Out-Null
$firmware = Join-Path $dir 'CLOUDHV.fd'

if (-not (Test-Path $firmware)) {
    # Le firmware ne prend son nom définitif qu'une fois complet et vérifié.
    $new = "$firmware.partiel"
    Write-Host "Téléchargement de $url"
    [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
    Invoke-WebRequest $url -OutFile $new -UseBasicParsing
    if ((Get-FileHash $new -Algorithm SHA256).Hash -ne $sha256) {
        Remove-Item $new
        throw 'Somme SHA-256 incorrecte : firmware abîmé pendant le téléchargement, recommencez.'
    }
    Move-Item $new $firmware
}
Write-Host "Le firmware UEFI est prêt dans $dir."
