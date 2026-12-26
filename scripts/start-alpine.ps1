# Démarre Alpine Linux depuis son disque virtuel, images\alpine\alpine.img.
# Au premier lancement, télécharge Alpine et l'installe sur un disque neuf.
param(
    [int]$DiskSize = 4096, # Mio, à la création seulement
    [int]$Memory = 512     # Mio
)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot
$images = Join-Path $root 'images\alpine'
$disk = Join-Path $images 'alpine.img'
$vmm = Join-Path $root 'target\release\vmm-cli.exe'

$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
& $cargo build --quiet --release --package vmm-cli --manifest-path (Join-Path $root 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'La compilation a échoué.' }

& (Join-Path $PSScriptRoot 'fetch-alpine.ps1')
$iso = (Get-ChildItem $images -Filter 'alpine-virt-*.iso' | Select-Object -Last 1).FullName
$system = '--kernel-iso', $iso, '--kernel', 'boot/vmlinuz-virt', '--initrd', 'boot/initramfs-virt'

if (-not (Test-Path $disk)) {
    Write-Host 'Installation d''Alpine sur un disque neuf...'
    # Le disque ne prend son nom définitif qu'une fois l'installation réussie.
    $new = "$disk.nouveau"
    if (Test-Path $new) { Remove-Item $new }
    & $vmm create-disk $new --size $DiskSize
    if ($LASTEXITCODE -ne 0) { throw 'Création du disque impossible.' }
    & $vmm boot @system --memory $Memory `
        --init-script (Join-Path $PSScriptRoot 'alpine-install.sh') `
        --disk $new --read-only-disk $iso | Tee-Object -Variable log
    if (-not ($log -match 'INSTALLATION REUSSIE')) { throw 'L''installation a échoué.' }
    Move-Item $new $disk
}

Write-Host 'Identifiant : root (sans mot de passe). « poweroff » pour éteindre.'
& $vmm boot @system --memory $Memory --net --disk $disk `
    --append 'root=/dev/vda rootfstype=ext4 modules=virtio_pci,virtio_blk,ext4'
exit $LASTEXITCODE
