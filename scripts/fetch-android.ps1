# Télécharge l'image d'Android (LineageOS pour machines virtuelles) depuis GitHub, vérifie
# sa somme SHA-256 et en sort le disque du système, « android.qcow2 », dans le dossier donné.
# Avec -google, fait de même pour l'Android de Google : « google.img ». Sa licence doit avoir
# été acceptée avant : https://developer.android.com/topic/generic-system-image/releases
# Un téléchargement interrompu reprend où il en était.
param([Parameter(Mandatory)][string]$dir, [switch]$google)
# Kernos lit les messages en UTF-8.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem

# Kernos connaît aussi la taille des archives, pour montrer l'avancement.
function Get-Image([string]$url, [long]$size, [string]$sha256, [string]$archive, [string]$entry, [string]$image) {
    $zip = Join-Path $dir $archive
    $image = Join-Path $dir $image
    # Déjà extraite avant une interruption.
    if (Test-Path -LiteralPath $image) { return }

    $file = [IO.File]::Open($zip, 'OpenOrCreate', 'Write')
    try {
        if ($file.Length -gt $size) { $file.SetLength(0) }
        if ($file.Length -lt $size) {
            [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
            $request = [Net.HttpWebRequest]::Create($url)
            $request.UserAgent = 'Kernos'
            if ($file.Length) { $request.AddRange([long]$file.Length) }
            $response = $request.GetResponse()
            # Sans reprise possible, le serveur renvoie tout depuis le début.
            if ($response.StatusCode -ne 'PartialContent') { $file.SetLength(0) }
            $null = $file.Seek(0, 'End')
            $response.GetResponseStream().CopyTo($file, 1MB)
            $response.Close()
            if ($file.Length -lt $size) { throw 'La connexion a été coupée : recommencez pour reprendre le téléchargement.' }
        }
    } finally {
        $file.Close()
    }
    if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $sha256) {
        Remove-Item -LiteralPath $zip
        throw 'Somme SHA-256 incorrecte : image abîmée pendant le téléchargement, recommencez.'
    }

    $contents = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $found = $contents.Entries | Where-Object Name -eq $entry | Select-Object -First 1
        [IO.Compression.ZipFileExtensions]::ExtractToFile($found, "$image.partiel", $true)
    } finally {
        $contents.Dispose()
    }
    # Sous son vrai nom, l'image est complète.
    Move-Item -LiteralPath "$image.partiel" $image
    Remove-Item -LiteralPath $zip
}

$version = 'v2026.12.17'
$name = 'UTM-VM-lineage-24.0-20261217-jqssun-virtio_x86_64.zip'
$url = "https://github.com/jqssun/android-lineage-qemu/releases/download/$version/$name"
$sha256 = 'b15676f176ae75c6fd01bc187b1aec13fd55ff34ba79c9b2d13d684fd8883e4d'
Get-Image $url 1204614752 $sha256 'android.partiel' 'vda.qcow2' 'android.qcow2'

if ($google) {
    $name = 'gsi_gms_x86_64-exp-CP4A.261205.010-16984108-2736f161.zip'
    $url = "https://dl.google.com/developers/android/cinnamonbun/images/gsi/$name"
    $sha256 = '2736f161f4e55827af488baa780aaef9ff26bd46a74ccc5fae8bf5674067bfa4'
    Get-Image $url 2182498735 $sha256 'google.partiel' 'system.img' 'google.img'
}
