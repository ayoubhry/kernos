# Télécharge l'image d'Android (LineageOS pour machines virtuelles) depuis GitHub, vérifie
# sa somme SHA-256 et en sort le disque du système, « android.qcow2 », dans le dossier donné.
# Un téléchargement interrompu reprend où il en était.
param([Parameter(Mandatory)][string]$dir)
# Kernos lit les messages en UTF-8.
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'

$version = 'v2026.12.17'
$sha256 = 'b15676f176ae75c6fd01bc187b1aec13fd55ff34ba79c9b2d13d684fd8883e4d'
# Kernos en connaît aussi la taille, pour montrer l'avancement.
$size = 1204614752
$name = 'UTM-VM-lineage-24.0-20261217-jqssun-virtio_x86_64.zip'
$url = "https://github.com/jqssun/android-lineage-qemu/releases/download/$version/$name"

$zip = Join-Path $dir 'android.partiel'
$disk = Join-Path $dir 'android.qcow2'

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
if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $sha256) {
    Remove-Item $zip
    throw 'Somme SHA-256 incorrecte : image abîmée pendant le téléchargement, recommencez.'
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($zip)
try {
    $entry = $archive.Entries | Where-Object Name -eq 'vda.qcow2' | Select-Object -First 1
    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $disk, $true)
} finally {
    $archive.Dispose()
}
Remove-Item $zip
