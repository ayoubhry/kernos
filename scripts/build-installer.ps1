# Compile Kernos et fabrique son installateur, dist\Kernos-<version>.msi, avec les
# seuls outils de Windows : makecab et le service Windows Installer.
#
# -Certificate : empreinte d'un certificat de signature de code installé sur ce PC,
# clé USB ou puce comprises. Le programme et l'installateur sont alors signés et datés ;
# seule leur empreinte part au serveur d'horodatage, jamais les fichiers.
param([switch]$SkipBuild, [string]$Certificate, [string]$TimestampServer = 'http://timestamp.digicert.com')
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot
$work = Join-Path $root 'target\installer'
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$manifest = Join-Path $root 'Cargo.toml'
$version = (Select-String $manifest -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$msi = Join-Path $root "dist\Kernos-$version.msi"

# Trouvé avant de compiler, pour échouer tout de suite.
if ($Certificate) {
    $thumbprint = $Certificate -replace '[^0-9A-Fa-f]'
    $signer = Get-ChildItem Cert:\CurrentUser\My, Cert:\LocalMachine\My -CodeSigningCert |
        Where-Object { $_.Thumbprint -eq $thumbprint -and $_.HasPrivateKey } | Select-Object -First 1
    if (-not $signer) { throw "Aucun certificat de signature de code n'a cette empreinte sur ce PC." }
}
function Add-Signature([string]$path) {
    $signature = Set-AuthenticodeSignature -FilePath $path -Certificate $signer -HashAlgorithm SHA256 `
        -IncludeChain NotRoot -TimestampServer $TimestampServer
    # Sans date, la signature cesserait de valoir à l'expiration du certificat.
    if ($signature.Status -ne 'Valid' -or -not $signature.TimeStamperCertificate) {
        throw "Signature de $path impossible : $($signature.StatusMessage)"
    }
}

if (-not $SkipBuild) {
    # Sinon, Kernos demanderait Visual C++, absent d'un Windows neuf.
    # Les messages d'erreur ne doivent pas non plus citer les dossiers de ce PC.
    $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
    $env:CARGO_ENCODED_RUSTFLAGS = '-Ctarget-feature=+crt-static',
        "--remap-path-prefix=$cargoHome=cargo", "--remap-path-prefix=$root=kernos" -join [char]0x1f
    & $cargo build --release --locked --package vmm-gui --manifest-path $manifest
    if ($LASTEXITCODE -ne 0) { throw 'La compilation a échoué.' }
}
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory -Force $work, (Split-Path $msi) | Out-Null

# --- Licences des bibliothèques incluses dans le programme ---

$json = & $cargo metadata --format-version 1 --locked --manifest-path $manifest | Out-String
$used = & $cargo tree --locked --package vmm-gui --edges normal --prefix none `
    --target x86_64-pc-windows-msvc --format '{p}' --manifest-path $manifest |
    ForEach-Object { ($_ -split ' ')[0, 1] -join ' ' } | Sort-Object -Unique
$packages = ($json | ConvertFrom-Json).packages |
    Where-Object { $_.source -and $used -contains "$($_.name) v$($_.version)" } |
    Sort-Object name, version
$texts = [ordered]@{}
foreach ($package in $packages) {
    Get-ChildItem (Split-Path $package.manifest_path) -File |
        Where-Object Name -Match '^(licen[cs]e|copying|notice|unlicense)' | ForEach-Object {
            $text = [IO.File]::ReadAllText($_.FullName).Replace("`r`n", "`n").Trim()
            if (-not $texts.Contains($text)) { $texts[$text] = @() }
            $texts[$text] += "$($package.name) $($package.version)"
        }
}
# Ce que Kernos contient d'autre que des bibliothèques de Rust.
$embedded = [ordered]@{
    'Puce TPM : ms-tpm-20-ref de Microsoft' = 'crates\vmm-tpm\vendor\LICENSE'
    'Puce TPM : ms-tpm-20-ref-rs de Microsoft' = 'crates\vmm-tpm\vendor\LICENSE-ms-tpm-20-ref-rs'
    'Firmware UEFI : EDK2 et OpenSSL' = 'crates\vmm-core\firmware\LICENSE.txt'
    'Pilote d''écran pour Windows : viogpudo de Red Hat' = 'crates\vmm-cli\drivers\viogpudo\LICENSE.txt'
    'Accélération 3D : virglrenderer' = '3d\LICENCE-virglrenderer.txt'
    'Accélération 3D : libepoxy' = '3d\LICENCE-libepoxy.txt'
    'Accélération 3D : winpthreads de mingw-w64' = '3d\LICENCE-libwinpthread.txt'
    'Accélération 3D : libgcc de GCC' = '3d\LICENCE-libgcc.txt'
}
foreach ($name in $embedded.Keys) {
    $text = [IO.File]::ReadAllText((Join-Path $root $embedded[$name])).Replace("`r`n", "`n").Trim()
    if (-not $texts.Contains($text)) { $texts[$text] = @() }
    $texts[$text] += $name
}
$notice = [Text.StringBuilder]::new()
$null = $notice.AppendLine("Kernos contient les bibliothèques libres suivantes, et la bibliothèque standard`n" +
    "de Rust (MIT ou Apache-2.0).`n")
foreach ($package in $packages) {
    $null = $notice.AppendLine("$($package.name) $($package.version) : $($package.license) $($package.repository)")
}
foreach ($text in $texts.Keys) {
    $names = ($texts[$text] | Sort-Object -Unique) -join ', '
    $null = $notice.AppendLine("`n$('=' * 78)`n$names`n$('=' * 78)`n`n$text")
}
$utf8 = New-Object Text.UTF8Encoding $true
$notices = Join-Path $work 'licences.txt'
[IO.File]::WriteAllText($notices, $notice.ToString().Replace("`r`n", "`n").Replace("`n", "`r`n"), $utf8)

# --- Fichiers installés : identifiant, composant, nom court|nom long, source ---

$exe = Join-Path $root 'target\release\vmm-gui.exe'
if ($Certificate) {
    Copy-Item $exe "$work\Kernos.exe"
    $exe = "$work\Kernos.exe"
    Add-Signature $exe
}
$files = @(
    @('Kernos.exe', 'Programme', 'Kernos.exe', $exe),
    @('Licence', 'Programme', 'LICENCE.txt', (Join-Path $root 'LICENSE')),
    @('Licences', 'Programme', 'TIERS.txt|Licences des bibliothèques.txt', $notices),
    @('Alpine', 'Scripts', 'ALPINE.ps1|fetch-alpine.ps1', (Join-Path $PSScriptRoot 'fetch-alpine.ps1')),
    @('Android', 'Scripts', 'ANDROID.ps1|fetch-android.ps1', (Join-Path $PSScriptRoot 'fetch-android.ps1')),
    @('Installation', 'Scripts', 'INSTALL.sh|alpine-install.sh', (Join-Path $PSScriptRoot 'alpine-install.sh')),
    @('Virgl', 'Acceleration', 'VIRGL.dll|libvirglrenderer-1.dll', (Join-Path $root '3d\libvirglrenderer-1.dll')),
    @('VirglVulkan', 'Acceleration', 'VIRGLVK.dll|libvirglrenderer-vulkan.dll', (Join-Path $root '3d\libvirglrenderer-vulkan.dll')),
    @('Epoxy', 'Acceleration', 'EPOXY.dll|libepoxy-0.dll', (Join-Path $root '3d\libepoxy-0.dll')),
    @('Winpthread', 'Acceleration', 'PTHREAD.dll|libwinpthread-1.dll', (Join-Path $root '3d\libwinpthread-1.dll')),
    @('Libgcc', 'Acceleration', 'LIBGCC.dll|libgcc_s_seh-1.dll', (Join-Path $root '3d\libgcc_s_seh-1.dll'))
)
$directives = @('.Set CabinetNameTemplate=kernos.cab', ".Set DiskDirectoryTemplate=`"$work`"",
    '.Set MaxDiskSize=0', '.Set Cabinet=on', '.Set Compress=on', '.Set CompressionType=LZX',
    '.Set CompressionMemory=21', '.Set RptFileName=nul', '.Set InfFileName=nul')
$directives += $files | ForEach-Object { "`"$($_[3])`" $($_[0])" }
# makecab lit ses consignes dans la page de codes de Windows.
[IO.File]::WriteAllLines("$work\kernos.ddf", $directives, [Text.Encoding]::Default)
$log = & "$env:SystemRoot\System32\makecab.exe" /F "$work\kernos.ddf"
if ($LASTEXITCODE -ne 0) { throw "Compression impossible.`n$($log -join "`n")" }

# --- Image des fenêtres : le logo sur fond blanc ---

Add-Type -AssemblyName System.Drawing
$side = New-Object Drawing.Bitmap 360, 660
$canvas = [Drawing.Graphics]::FromImage($side)
$canvas.Clear([Drawing.Color]::White)
$canvas.InterpolationMode = 'HighQualityBicubic'
# Dans l'icône, l'image de 256 points, notée 0, est un PNG à fond transparent.
$ico = [IO.File]::ReadAllBytes((Join-Path $root 'crates\vmm-gui\assets\kernos.ico'))
$entry = 6
while ($ico[$entry] -ne 0) { $entry += 16 }
$png = New-Object IO.MemoryStream $ico, ([BitConverter]::ToInt32($ico, $entry + 12)), ([BitConverter]::ToInt32($ico, $entry + 8))
$logo = [Drawing.Image]::FromStream($png)
$canvas.DrawImage($logo, 50, 190, 260, 260)
$logo.Dispose()
$canvas.Dispose()
$side.Save("$work\cote.bmp", [Drawing.Imaging.ImageFormat]::Bmp)
$side.Dispose()

# --- Base de données de Windows Installer ---

function Invoke-Com($object, [string]$name, [string]$kind, [object[]]$arguments) {
    # COM refuse les valeurs que PowerShell a enveloppées.
    $values = [object[]]@($arguments | ForEach-Object { if ($null -eq $_) { $null } else { $_.PSObject.BaseObject } })
    $object.GetType().InvokeMember($name, $kind, $null, $object, $values)
}
$installer = New-Object -ComObject WindowsInstaller.Installer
if (Test-Path $msi) { Remove-Item $msi }
$database = Invoke-Com $installer 'OpenDatabase' 'InvokeMethod' @($msi, 3) # 3 : création

function Invoke-Sql([string]$sql, [object[]]$values, [string]$stream) {
    $view = Invoke-Com $database 'OpenView' 'InvokeMethod' @($sql)
    $record = Invoke-Com $installer 'CreateRecord' 'InvokeMethod' @([Math]::Max($values.Count, 1))
    for ($i = 0; $i -lt $values.Count; $i++) {
        if ($null -eq $values[$i]) { continue }
        if ($stream -and $i -eq $values.Count - 1) {
            Invoke-Com $record 'SetStream' 'InvokeMethod' @(($i + 1), $stream) | Out-Null
        } elseif ($values[$i] -is [int]) {
            Invoke-Com $record 'IntegerData' 'SetProperty' @(($i + 1), $values[$i]) | Out-Null
        } else {
            Invoke-Com $record 'StringData' 'SetProperty' @(($i + 1), [string]$values[$i]) | Out-Null
        }
    }
    Invoke-Com $view 'Execute' 'InvokeMethod' @($record) | Out-Null
    Invoke-Com $view 'Close' 'InvokeMethod' @() | Out-Null
}

# `columns` : « nom type », où les colonnes marquées d'une étoile forment la clé.
function Add-Table([string]$name, [string[]]$columns, [object[]]$rows, [string]$stream) {
    $names = $columns | ForEach-Object { '`' + ($_.TrimStart('*') -split ' ', 2)[0] + '`' }
    if ($name -ne '_Streams') {
        $definitions = foreach ($column in $columns) {
            $parts = $column.TrimStart('*') -split ' ', 2
            "``$($parts[0])`` $($parts[1])"
        }
        $keys = $columns | Where-Object { $_[0] -eq '*' } |
            ForEach-Object { '`' + ($_.TrimStart('*') -split ' ', 2)[0] + '`' }
        Invoke-Sql "CREATE TABLE ``$name`` ($($definitions -join ', ') PRIMARY KEY $($keys -join ', '))" @() ''
    }
    $holes = ($columns | ForEach-Object { '?' }) -join ', '
    foreach ($row in $rows) {
        if ($row.Count -ne $columns.Count) { throw "$name : ligne incomplète ($($row -join ' ; '))" }
        try {
            Invoke-Sql "INSERT INTO ``$name`` ($($names -join ', ')) VALUES ($holes)" $row $stream
        } catch { throw "$name : $($row -join ' ; ') : $($_.Exception.InnerException.Message)" }
    }
}

# Page de codes du français, à fixer avant tout texte accentué.
[IO.File]::WriteAllText("$work\codepage.idt", "`r`n`r`n1252`t_ForceCodepage`r`n", [Text.Encoding]::ASCII)
Invoke-Com $database 'Import' 'InvokeMethod' @($work, 'codepage.idt') | Out-Null

$key = 'CHAR(72) NOT NULL'
$text = 'CHAR(255)'
$long = 'LONGCHAR LOCALIZABLE'
$number = 'SHORT'

Add-Table 'Property' @("*Property $key", 'Value LONGCHAR NOT NULL LOCALIZABLE') @(
    @('ProductName', 'Kernos'),
    @('ProductVersion', $version),
    @('ProductLanguage', '1036'),
    @('ProductCode', [Guid]::NewGuid().ToString('B').ToUpper()),
    # Ne doit jamais changer : relie entre elles les versions de Kernos.
    @('UpgradeCode', '{8E0B1D52-6A0C-4E0F-9B7A-3C5D2F41A6E9}'),
    @('Manufacturer', 'ayoubhry'),
    @('ALLUSERS', '1'),
    @('ARPPRODUCTICON', 'kernos.ico'),
    @('ARPURLINFOABOUT', 'https://github.com/ayoubhry/kernos'),
    @('ARPNOMODIFY', '1'),
    @('DESKTOPSHORTCUT', '1'),
    @('LAUNCHAPP', '1'),
    @('DefaultUIFont', 'Normal'),
    @('ErrorDialog', 'ErrorDlg'),
    # Sinon, une installation silencieuse fermerait Kernos avec ses VM en marche.
    @('MSIRESTARTMANAGERCONTROL', 'Disable'),
    @('SecureCustomProperties', 'DESKTOPSHORTCUT;ENABLEHYPERV;INSTALLDIR;NEWERFOUND;OLDERFOUND;WINHV')
)
Add-Table 'Directory' @("*Directory $key", 'Directory_Parent CHAR(72)', 'DefaultDir CHAR(255) NOT NULL LOCALIZABLE') @(
    @('TARGETDIR', $null, 'SourceDir'),
    @('ProgramFiles64Folder', 'TARGETDIR', '.'),
    @('INSTALLDIR', 'ProgramFiles64Folder', 'Kernos'),
    @('ScriptsDir', 'INSTALLDIR', 'scripts'),
    @('AccelerationDir', 'INSTALLDIR', '3d'),
    @('ProgramMenuFolder', 'TARGETDIR', '.'),
    @('DesktopFolder', 'TARGETDIR', '.')
)
# 256 : composant 64 bits ; 4 : repéré par une valeur du registre.
Add-Table 'Component' @("*Component $key", 'ComponentId CHAR(38)', "Directory_ $key", "Attributes $number NOT NULL",
    "Condition $text", 'KeyPath CHAR(72)') @(
    @('Programme', '{3F6D3C1B-0D0B-4F43-8D5C-6B1E0A7C9D11}', 'INSTALLDIR', 256, $null, 'Kernos.exe'),
    @('Scripts', '{A17C2E94-5B7F-4C55-9E0A-1D8F3B6A2C22}', 'ScriptsDir', 256, $null, 'Alpine'),
    @('Acceleration', '{5E2B7D18-94C3-4A6F-B0D5-2F7A8C1E6B44}', 'AccelerationDir', 256, $null, 'Virgl'),
    @('Bureau', '{C94E8A70-2E6D-4B1C-A3F7-7E5B9D0C4F33}', 'INSTALLDIR', 260, 'DESKTOPSHORTCUT', 'Bureau')
)
Add-Table 'Feature' @('*Feature CHAR(38) NOT NULL', 'Feature_Parent CHAR(38)', 'Title CHAR(64) LOCALIZABLE',
    'Description CHAR(255) LOCALIZABLE', "Display $number", "Level $number NOT NULL", 'Directory_ CHAR(72)',
    "Attributes $number NOT NULL") @(, @('Kernos', $null, 'Kernos', $null, 1, 1, 'INSTALLDIR', 0))
Add-Table 'FeatureComponents' @('*Feature_ CHAR(38) NOT NULL', "*Component_ $key") @(
    @('Kernos', 'Programme'), @('Kernos', 'Scripts'), @('Kernos', 'Acceleration'), @('Kernos', 'Bureau'))

$sequence = 0
$rows = foreach ($file in $files) {
    $sequence++
    $item = Get-Item $file[3]
    $fileVersion = $null
    $language = $null
    if ($item.Extension -eq '.exe') {
        $info = $item.VersionInfo
        $fileVersion = '{0}.{1}.{2}.{3}' -f $info.FileMajorPart, $info.FileMinorPart, $info.FileBuildPart, $info.FilePrivatePart
        $language = '0'
    }
    , @($file[0], $file[1], $file[2], [int]$item.Length, $fileVersion, $language, 512, $sequence)
}
Add-Table 'File' @("*File $key", "Component_ $key", 'FileName CHAR(255) NOT NULL LOCALIZABLE', 'FileSize LONG NOT NULL',
    'Version CHAR(72)', 'Language CHAR(20)', "Attributes $number", "Sequence $number NOT NULL") $rows
Add-Table 'Media' @("*DiskId $number NOT NULL", "LastSequence $number NOT NULL", 'DiskPrompt CHAR(64) LOCALIZABLE',
    'Cabinet CHAR(255)', 'VolumeLabel CHAR(32)', 'Source CHAR(72)') @(, @(1, $sequence, $null, '#kernos.cab', $null, $null))
Add-Table '_Streams' @('Name', 'Data') @(, @('kernos.cab', 'x')) "$work\kernos.cab"
Add-Table 'Icon' @("*Name $key", 'Data OBJECT NOT NULL') @(, @('kernos.ico', 'x')) `
    (Join-Path $root 'crates\vmm-gui\assets\kernos.ico')
Add-Table 'Binary' @("*Name $key", 'Data OBJECT NOT NULL') @(, @('Cote', 'x')) "$work\cote.bmp"

Add-Table 'Shortcut' @("*Shortcut $key", "Directory_ $key", 'Name CHAR(128) NOT NULL LOCALIZABLE', "Component_ $key",
    "Target $key", "Arguments $text", 'Description CHAR(255) LOCALIZABLE', "Hotkey $number", 'Icon_ CHAR(72)',
    "IconIndex $number", "ShowCmd $number", 'WkDir CHAR(72)') @(
    @('MenuDemarrer', 'ProgramMenuFolder', 'Kernos', 'Programme', '[#Kernos.exe]', $null, 'Machines virtuelles', $null, $null, $null, 1, 'INSTALLDIR'),
    @('Bureau', 'DesktopFolder', 'Kernos', 'Bureau', '[#Kernos.exe]', $null, 'Machines virtuelles', $null, $null, $null, 1, 'INSTALLDIR')
)
# -1 : registre de la machine ou de l'utilisateur, selon l'installation.
Add-Table 'Registry' @("*Registry $key", "Root $number NOT NULL", 'Key CHAR(255) NOT NULL LOCALIZABLE', 'Name CHAR(255) LOCALIZABLE',
    "Value $long", "Component_ $key") @(, @('Bureau', -1, 'Software\Kernos', 'RaccourciBureau', '#1', 'Bureau'))

# 768 : bornes comprises, ce qui remplace aussi une compilation de même version.
Add-Table 'Upgrade' @('*UpgradeCode CHAR(38) NOT NULL', '*VersionMin CHAR(20)', '*VersionMax CHAR(20)', '*Language CHAR(255)',
    '*Attributes LONG NOT NULL', 'Remove CHAR(255)', 'ActionProperty CHAR(72) NOT NULL') @(
    @('{8E0B1D52-6A0C-4E0F-9B7A-3C5D2F41A6E9}', '0.0.0', $version, $null, 768, $null, 'OLDERFOUND'),
    @('{8E0B1D52-6A0C-4E0F-9B7A-3C5D2F41A6E9}', $version, $null, $null, 2, $null, 'NEWERFOUND')
)
Add-Table 'LaunchCondition' @('*Condition CHAR(255) NOT NULL', 'Description CHAR(255) NOT NULL LOCALIZABLE') @(
    , @('Installed OR VersionNT64 >= 603', 'Kernos demande Windows 10 ou 11, en 64 bits.'))
# Ce fichier n'existe que si la « Plateforme de l'hyperviseur Windows » est activée.
Add-Table 'AppSearch' @("*Property $key", "*Signature_ $key") @(, @('WINHV', 'WinHvPlatform'))
Add-Table 'Signature' @("*Signature $key", 'FileName CHAR(255) NOT NULL', 'MinVersion CHAR(20)', 'MaxVersion CHAR(20)',
    'MinSize LONG', 'MaxSize LONG', 'MinDate LONG', 'MaxDate LONG', "Languages $text") @(
    , @('WinHvPlatform', 'WinHvPlatform.dll', $null, $null, $null, $null, $null, $null, $null))
Add-Table 'DrLocator' @("*Signature_ $key", '*Parent CHAR(72)', '*Path CHAR(255)', "Depth $number") @(
    , @('WinHvPlatform', $null, '[System64Folder]', 0))

# 51 : fixe une propriété ; 19 : erreur ; 210 : lance Kernos sans l'attendre ;
# 3170 : lance un programme de Windows en administrateur, sans échouer avec lui.
Add-Table 'CustomAction' @("*Action $key", "Type $number NOT NULL", 'Source CHAR(72)', 'Target CHAR(255)') @(
    @('ProposerHyperviseur', 51, 'ENABLEHYPERV', '1'),
    @('RefuserAncienne', 19, $null, 'Une version plus récente de Kernos est déjà installée.'),
    @('LancerKernos', 210, 'Kernos.exe', $null),
    @('ActiverHyperviseur', 3170, 'System64Folder',
        '"[System64Folder]dism.exe" /online /quiet /norestart /enable-feature /featurename:HypervisorPlatform')
)
$needsHypervisor = 'ENABLEHYPERV AND NOT WINHV AND NOT REMOVE'
$sequenceColumns = @("*Action $key", "Condition $text", "Sequence $number")
Add-Table 'InstallUISequence' $sequenceColumns @(
    @('AppSearch', $null, 50), @('FindRelatedProducts', $null, 75), @('LaunchConditions', $null, 100),
    @('RefuserAncienne', 'NEWERFOUND', 110), @('CostInitialize', $null, 800), @('FileCost', $null, 900),
    @('CostFinalize', $null, 1000), @('ProposerHyperviseur', 'NOT WINHV AND NOT Installed', 1200),
    @('WelcomeDlg', 'NOT Installed', 1230), @('MaintenanceDlg', 'Installed AND NOT REMOVE', 1250),
    @('ProgressDlg', $null, 1280), @('ExecuteAction', $null, 1300),
    @('ExitDlg', $null, -1), @('UserExitDlg', $null, -2), @('FatalErrorDlg', $null, -3)
)
Add-Table 'InstallExecuteSequence' $sequenceColumns @(
    @('AppSearch', $null, 50), @('FindRelatedProducts', $null, 75), @('LaunchConditions', $null, 100),
    @('RefuserAncienne', 'NEWERFOUND', 110), @('ValidateProductID', $null, 700),
    @('CostInitialize', $null, 800), @('FileCost', $null, 900), @('CostFinalize', $null, 1000),
    @('InstallValidate', $null, 1400), @('InstallInitialize', $null, 1500), @('RemoveExistingProducts', $null, 1510),
    @('ProcessComponents', $null, 1600), @('UnpublishFeatures', $null, 1800), @('RemoveRegistryValues', $null, 2600),
    @('RemoveShortcuts', $null, 3200), @('RemoveFiles', $null, 3500), @('InstallFiles', $null, 4000),
    @('CreateShortcuts', $null, 4500), @('WriteRegistryValues', $null, 5000),
    @('ActiverHyperviseur', $needsHypervisor, 5900), @('RegisterUser', $null, 6000), @('RegisterProduct', $null, 6100),
    @('PublishFeatures', $null, 6300), @('PublishProduct', $null, 6400), @('InstallFinalize', $null, 6600),
    @('ScheduleReboot', $needsHypervisor, 6650)
)
# Extraction sans installation : msiexec /a.
Add-Table 'AdminExecuteSequence' $sequenceColumns @(
    @('CostInitialize', $null, 800), @('FileCost', $null, 900), @('CostFinalize', $null, 1000),
    @('InstallValidate', $null, 1400), @('InstallInitialize', $null, 1500), @('InstallAdminPackage', $null, 3900),
    @('InstallFiles', $null, 4000), @('InstallFinalize', $null, 6600)
)

# --- Fenêtres, en unités de Windows Installer (un douzième de la hauteur du texte) ---

Add-Table 'TextStyle' @("*TextStyle $key", 'FaceName CHAR(32) NOT NULL', "Size $number NOT NULL", 'Color LONG', "StyleBits $number") @(
    @('Normal', 'Segoe UI', 9, $null, $null), @('Titre', 'Segoe UI Semibold', 15, $null, $null),
    @('Fort', 'Segoe UI Semibold', 9, $null, $null))

$script:dialogs = @()
$script:controls = @()
$script:events = @()
$script:conditions = @()
$script:mappings = @()
$plain = 196611 # visible, actif, fond transparent, « & » ordinaire

# Une fenêtre large montre le logo à gauche.
function Add-Dialog([string]$name, [int]$attributes, [string]$first, [string]$default, [string]$cancel, [object[]]$items, [switch]$Small) {
    $width = if ($Small) { 260 } else { 370 }
    $height = if ($Small) { 95 } else { 250 }
    $script:dialogs += , @($name, 50, 50, $width, $height, $attributes, '[ProductName]', $first, $default, $cancel)
    if (-not $Small) {
        $items = @(@('Image', 'Bitmap', 0, 0, 114, 210, 1, $null, 'Cote', $null),
            @('Ligne', 'Line', 0, 210, 370, 0, 1, $null, $null, $null)) + $items
    }
    foreach ($item in $items) {
        $script:controls += , (@($name) + $item)
    }
}
# Chaque fonction rend une liste d'un seul élément de fenêtre, que « + » assemble.
function Get-Title([string]$value) { , (, @('Titre', 'Text', 130, 18, 225, 40, $plain, $null, "{\Titre}$value", $null)) }
function Get-Text([string]$name, [int]$y, [int]$height, [string]$value) { , (, @($name, 'Text', 130, $y, 225, $height, $plain, $null, $value, $null)) }
function Get-Button([string]$name, [int]$x, [string]$value, [string]$next, [int]$attributes = 3, [int]$width = 66, [int]$y = 222) {
    , (, @($name, 'PushButton', $x, $y, $width, 18, $attributes, $null, $value, $next))
}
function Add-Event([string]$dialog, [string]$control, [string]$event, [string]$argument, [string]$condition = '1', [int]$order = 1) {
    $script:events += , @($dialog, $control, $event, $argument, $condition, $order)
}
$shield = 8388611 # bouton avec le bouclier de Windows

Add-Dialog 'WelcomeDlg' 7 'Installer' 'Installer' 'Annuler' ((Get-Title 'Installer Kernos') +
    (Get-Text 'Texte' 46 40 "Kernos crée et lance des machines virtuelles Linux et Windows. C'est un logiciel libre, sous licence GPLv3.") +
    (Get-Text 'DossierTexte' 86 10 "Dossier d'installation :") +
    , @('Dossier', 'PathEdit', 130, 98, 225, 15, 3, 'INSTALLDIR', $null, 'Raccourci') +
    , @('Raccourci', 'CheckBox', 130, 120, 225, 12, 3, 'DESKTOPSHORTCUT', 'Créer un raccourci sur le Bureau', 'Hyperviseur') +
    , @('Hyperviseur', 'CheckBox', 130, 136, 225, 12, 2, 'ENABLEHYPERV', "Activer la « Plateforme de l'hyperviseur Windows »", 'Installer') +
    , @('HyperviseurTexte', 'Text', 142, 149, 213, 28, 196610, $null, "Kernos en a besoin, et elle n'est pas activée sur ce PC. Il faudra le redémarrer.", $null) +
    (Get-Text 'Donnees' 178 28 'Vos VM seront rangées dans le dossier Kernos de votre dossier personnel.') +
    (Get-Button 'Installer' 218 'Installer' 'Annuler' $shield) + (Get-Button 'Annuler' 290 'Annuler' 'Dossier'))
Add-Event 'WelcomeDlg' 'Installer' 'SetTargetPath' 'INSTALLDIR'
Add-Event 'WelcomeDlg' 'Installer' 'EndDialog' 'Return' '1' 2
Add-Event 'WelcomeDlg' 'Annuler' 'EndDialog' 'Exit'
$script:conditions += , @('WelcomeDlg', 'Hyperviseur', 'Show', 'NOT WINHV')
$script:conditions += , @('WelcomeDlg', 'HyperviseurTexte', 'Show', 'NOT WINHV')

Add-Dialog 'MaintenanceDlg' 7 'Reparer' 'Reparer' 'Annuler' ((Get-Title 'Kernos est déjà installé') +
    (Get-Text 'Texte' 60 20 'Réparer remet en place les fichiers du programme.') +
    (Get-Text 'Donnees' 84 40 'Désinstaller retire le programme. Vos VM restent dans le dossier Kernos de votre dossier personnel.') +
    (Get-Button 'Reparer' 146 'Réparer' 'Desinstaller' $shield) +
    (Get-Button 'Desinstaller' 218 'Désinstaller' 'Annuler' $shield) + (Get-Button 'Annuler' 290 'Annuler' 'Reparer'))
Add-Event 'MaintenanceDlg' 'Reparer' 'ReinstallMode' 'amus' '1' 1
Add-Event 'MaintenanceDlg' 'Reparer' 'Reinstall' 'ALL' '1' 2
Add-Event 'MaintenanceDlg' 'Reparer' 'EndDialog' 'Return' '1' 3
Add-Event 'MaintenanceDlg' 'Desinstaller' 'Remove' 'ALL' '1' 1
# Le choix fait ici n'est pas visible des fenêtres suivantes : le noter à part.
Add-Event 'MaintenanceDlg' 'Desinstaller' '[UNINSTALLING]' '1' '1' 2
Add-Event 'MaintenanceDlg' 'Desinstaller' 'EndDialog' 'Return' '1' 3
Add-Event 'MaintenanceDlg' 'Annuler' 'EndDialog' 'Exit'

Add-Dialog 'ProgressDlg' 5 'Annuler' 'Annuler' 'Annuler' ((Get-Title 'Un instant…') +
    (Get-Text 'Action' 86 20 '') +
    , @('Barre', 'ProgressBar', 130, 108, 225, 10, 65537, $null, $null, $null) +
    (Get-Button 'Annuler' 290 'Annuler' $null))
Add-Event 'ProgressDlg' 'Annuler' 'SpawnDialog' 'CancelDlg'
$script:mappings += , @('ProgressDlg', 'Action', 'ActionText', 'Text')
$script:mappings += , @('ProgressDlg', 'Barre', 'SetProgress', 'Progress')

Add-Dialog 'ExitDlg' 7 'Terminer' 'Terminer' 'Terminer' ((Get-Title "C'est terminé") +
    , @('Installe', 'Text', 130, 60, 225, 30, 196610, $null, "Kernos est installé. Il se trouve dans le menu Démarrer.", $null) +
    , @('Retire', 'Text', 130, 60, 225, 40, 196610, $null, 'Kernos est désinstallé. Vos VM restent dans le dossier Kernos de votre dossier personnel.', $null) +
    , @('Lancer', 'CheckBox', 130, 100, 225, 12, 2, 'LAUNCHAPP', 'Lancer Kernos', 'Terminer') +
    , @('Redemarrer', 'Text', 130, 100, 225, 30, 196610, $null, "Redémarrez le PC avant de lancer une VM : l'hyperviseur ne démarre qu'avec Windows.", $null) +
    (Get-Button 'Terminer' 290 'Terminer' 'Lancer'))
Add-Event 'ExitDlg' 'Terminer' 'DoAction' 'LancerKernos' 'LAUNCHAPP AND NOT Installed AND WINHV' 1
Add-Event 'ExitDlg' 'Terminer' 'EndDialog' 'Return' '1' 2
$script:conditions += , @('ExitDlg', 'Installe', 'Show', 'NOT UNINSTALLING')
$script:conditions += , @('ExitDlg', 'Retire', 'Show', 'UNINSTALLING')
$script:conditions += , @('ExitDlg', 'Lancer', 'Show', 'NOT Installed AND WINHV')
$script:conditions += , @('ExitDlg', 'Redemarrer', 'Show', 'ENABLEHYPERV AND NOT WINHV AND NOT Installed')

Add-Dialog 'UserExitDlg' 7 'Fermer' 'Fermer' 'Fermer' ((Get-Title 'Opération annulée') +
    (Get-Text 'Texte' 60 30 "Rien n'a été modifié sur ce PC.") + (Get-Button 'Fermer' 290 'Fermer' $null))
Add-Event 'UserExitDlg' 'Fermer' 'EndDialog' 'Exit'
Add-Dialog 'FatalErrorDlg' 7 'Fermer' 'Fermer' 'Fermer' ((Get-Title "L'opération a échoué") +
    (Get-Text 'Texte' 60 40 "Les changements ont été annulés. Relancez l'installateur pour réessayer.") + (Get-Button 'Fermer' 290 'Fermer' $null))
Add-Event 'FatalErrorDlg' 'Fermer' 'EndDialog' 'Exit'

Add-Dialog 'CancelDlg' 3 'Non' 'Non' 'Non' (, @('Texte', 'Text', 16, 18, 228, 30, $plain, $null, "Annuler l'opération en cours ?", $null) +
    (Get-Button 'Oui' 106 'Oui' 'Non' 3 66 66) + (Get-Button 'Non' 178 'Non' 'Oui' 3 66 66)) -Small
Add-Event 'CancelDlg' 'Oui' 'EndDialog' 'Exit'
Add-Event 'CancelDlg' 'Non' 'EndDialog' 'Return'

# Windows Installer choisit les boutons utiles et les aligne lui-même.
$answers = @(@('Y', 'Oui', 'ErrorYes'), @('N', 'Non', 'ErrorNo'), @('A', 'Annuler', 'ErrorAbort'), @('C', 'Annuler', 'ErrorCancel'),
    @('I', 'Ignorer', 'ErrorIgnore'), @('O', 'OK', 'ErrorOk'), @('R', 'Réessayer', 'ErrorRetry'))
$items = , @('ErrorText', 'Text', 16, 12, 228, 48, $plain, $null, '', $null)
foreach ($answer in $answers) {
    $items += Get-Button $answer[0] 100 $answer[1] $null 3 66 66
    Add-Event 'ErrorDlg' $answer[0] 'EndDialog' $answer[2]
}
Add-Dialog 'ErrorDlg' 65539 'ErrorText' $null $null $items -Small

Add-Dialog 'FilesInUse' 19 'Reessayer' 'Reessayer' 'Quitter' ((Get-Title 'Kernos est ouvert') +
    (Get-Text 'Texte' 60 40 'Éteignez vos VM et fermez ces programmes, puis choisissez « Réessayer ».') +
    , @('Liste', 'ListBox', 130, 104, 225, 60, 7, 'FileInUseProcess', $null, $null) +
    (Get-Button 'Reessayer' 218 'Réessayer' 'Quitter') + (Get-Button 'Quitter' 290 'Annuler' 'Reessayer'))
Add-Event 'FilesInUse' 'Reessayer' 'EndDialog' 'Retry'
Add-Event 'FilesInUse' 'Quitter' 'EndDialog' 'Exit'

Add-Table 'Dialog' @("*Dialog $key", "HCentering $number NOT NULL", "VCentering $number NOT NULL", "Width $number NOT NULL",
    "Height $number NOT NULL", 'Attributes LONG', 'Title CHAR(128) LOCALIZABLE', 'Control_First CHAR(50) NOT NULL',
    'Control_Default CHAR(50)', 'Control_Cancel CHAR(50)') $script:dialogs
Add-Table 'Control' @("*Dialog_ $key", '*Control CHAR(50) NOT NULL', 'Type CHAR(20) NOT NULL', "X $number NOT NULL", "Y $number NOT NULL",
    "Width $number NOT NULL", "Height $number NOT NULL", 'Attributes LONG', 'Property CHAR(50)', "Text $long",
    'Control_Next CHAR(50)', 'Help CHAR(50) LOCALIZABLE') ($script:controls | ForEach-Object { , ($_ + $null) })
Add-Table 'ControlEvent' @("*Dialog_ $key", '*Control_ CHAR(50) NOT NULL', '*Event CHAR(50) NOT NULL', '*Argument CHAR(255) NOT NULL',
    '*Condition CHAR(255)', "Ordering $number") $script:events
Add-Table 'ControlCondition' @("*Dialog_ $key", '*Control_ CHAR(50) NOT NULL', '*Action CHAR(50) NOT NULL', '*Condition CHAR(255) NOT NULL') $script:conditions
Add-Table 'EventMapping' @("*Dialog_ $key", '*Control_ CHAR(50) NOT NULL', '*Event CHAR(50) NOT NULL', 'Attribute CHAR(50) NOT NULL') $script:mappings
Add-Table 'CheckBox' @("*Property $key", 'Value CHAR(64)') @(
    @('DESKTOPSHORTCUT', '1'), @('ENABLEHYPERV', '1'), @('LAUNCHAPP', '1'))
Add-Table 'ListBox' @("*Property $key", "*Order $number NOT NULL", 'Value CHAR(64) NOT NULL', 'Text CHAR(64) LOCALIZABLE') @()
Add-Table 'ActionText' @("*Action $key", "Description $long", 'Template LONGCHAR LOCALIZABLE') @(
    @('InstallValidate', 'Vérification du PC', $null), @('InstallFiles', 'Copie des fichiers', $null),
    @('RemoveFiles', 'Suppression des fichiers', $null), @('CreateShortcuts', 'Création des raccourcis', $null),
    @('RemoveExistingProducts', "Retrait de l'ancienne version", $null),
    @('ActiverHyperviseur', "Activation de l'hyperviseur Windows (quelques minutes)", $null),
    @('RegisterProduct', "Fin de l'installation", $null), @('Rollback', 'Annulation des changements', $null))

# --- Description du fichier ---

$summary = Invoke-Com $database 'SummaryInformation' 'GetProperty' @(20)
$values = @{ 1 = 1252; 2 = 'Installation de Kernos'; 3 = 'Kernos'; 4 = 'ayoubhry'; 6 = "Kernos $version"; 7 = 'x64;1036'
    9 = [Guid]::NewGuid().ToString('B').ToUpper(); 14 = 200; 15 = 2; 18 = 'Kernos'; 19 = 2 }
foreach ($id in $values.Keys) { Invoke-Com $summary 'Property' 'SetProperty' @($id, $values[$id]) | Out-Null }
Invoke-Com $summary 'Persist' 'InvokeMethod' @() | Out-Null
Invoke-Com $database 'Commit' 'InvokeMethod' @() | Out-Null
foreach ($object in $summary, $database, $installer) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($object) }
[GC]::Collect()
[GC]::WaitForPendingFinalizers()
if ($Certificate) { Add-Signature $msi }

Remove-Item -Recurse -Force $work
$size = [Math]::Round((Get-Item $msi).Length / 1MB, 1)
Write-Host "Installateur prêt : $msi ($size Mo)"
Write-Host "SHA-256 : $((Get-FileHash $msi -Algorithm SHA256).Hash)"
