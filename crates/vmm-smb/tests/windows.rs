//! Le vrai client de Windows, celui de cet ordinateur, utilise le partage.
//!
//! Exige Windows 11 24H2 ou plus récent, qui sait joindre un autre port que 445 :
//! `cargo test -p vmm-smb --test windows -- --ignored`
#![cfg(windows)]

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;

use vmm_devices::SharedFolder;
use vmm_smb::{FileServer, SHARE, USER};

struct TempFolder(PathBuf);

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Exécute ce script face au partage de ce dossier ; `$s` en est le chemin réseau et
/// `$d` le chemin local.
/// Windows retient un moment le port d'un serveur, et qu'il a disparu.
fn run(name: &str, (address, port): (&str, u16), read_only: bool, script: &str) {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/tmp");
    let folder = std::path::absolute(folder).unwrap();
    let folder = TempFolder(folder.join(format!("vmstudio-{}-smb-{name}", std::process::id())));
    std::fs::create_dir_all(&folder.0).unwrap();
    std::fs::write(folder.0.join("Été.txt"), "bonjour du PC").unwrap();
    let server = FileServer::new(SharedFolder::open(&folder.0, read_only).unwrap());
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let server = server.clone();
            std::thread::spawn(move || {
                let result = server.serve(stream.unwrap());
                println!("client parti : {result:?}");
            });
        }
    });
    let script = format!(
        "$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'
         [Console]::OutputEncoding = [Text.Encoding]::UTF8
         $s = '\\\\{address}\\{SHARE}'; $d = '{}'
         $clock = [Diagnostics.Stopwatch]::StartNew()
         function Check($what, $ok) {{
             if (-not $ok) {{ throw \"faux : $what\" }}
             \"$($clock.ElapsedMilliseconds) ms : $what\"
         }}
         function Refused($what, $do) {{ try {{ & $do }} catch {{ return }}; throw \"accepté : $what\" }}
         foreach ($try in 1..30) {{
             net use $s {USER} /user:{USER} /tcpport:{port} /persistent:no /requireintegrity
             if (-not $LASTEXITCODE) {{ break }}
             Start-Sleep 1
         }}
         if ($LASTEXITCODE) {{ throw 'connexion refusée' }}
         try {{ {script} }} finally {{ net use $s /delete /y | Out-Null }}
         'fini'",
        folder.0.display()
    );
    let units = script.encode_utf16().flat_map(u16::to_le_bytes);
    let encoded = base64(&units.collect::<Vec<u8>>());
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    println!("{text}");
    assert!(text.trim_end().ends_with("fini"), "{text}\n{errors}");
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let word = (0..3).fold(0, |word, i| {
            word << 8 | *chunk.get(i).unwrap_or(&0) as usize
        });
        for i in 0..4 {
            let letter = LETTERS[word >> (18 - 6 * i) & 63] as char;
            text.push(if i <= chunk.len() { letter } else { '=' });
        }
    }
    text
}

#[test]
#[ignore = "utilise le client réseau de Windows"]
fn windows_uses_the_folder() {
    run(
        "complet",
        ("127.0.0.1", 44571),
        false,
        r#"
        Check 'lecture' ([IO.File]::ReadAllText("$s\Été.txt") -eq 'bonjour du PC')
        Check 'casse ignorée' (Test-Path "$s\éTÉ.TXT")
        Check 'absent' (-not (Test-Path "$s\rien"))
        New-Item -ItemType Directory "$s\Dossier A\b\c" | Out-Null
        $big = New-Object byte[] 30000000; (New-Object Random 7).NextBytes($big)
        [IO.File]::WriteAllBytes("$d\grand", $big)
        $t = [Diagnostics.Stopwatch]::StartNew()
        Copy-Item "$s\grand" "$d\copie"; "lu en $($t.ElapsedMilliseconds) ms"; $t.Restart()
        Copy-Item "$d\grand" "$s\Dossier A\b\retour"; "écrit en $($t.ElapsedMilliseconds) ms"
        $h = (Get-FileHash "$d\grand").Hash
        Check 'copie lue' ((Get-FileHash "$d\copie").Hash -eq $h)
        Check 'copie écrite' ((Get-FileHash "$d\Dossier A\b\retour").Hash -eq $h)

        Set-Content "$s\note.txt" 'un'; Add-Content "$s\note.txt" 'deux'
        Check 'ajout' ((Get-Content "$d\note.txt") -join ',' -eq 'un,deux')
        Rename-Item "$s\note.txt" 'NOTE.txt'
        Check 'nouvelle casse' ((Get-ChildItem $d -Filter note.txt).Name -ceq 'NOTE.txt')
        Move-Item "$s\note.txt" "$s\Dossier A\b\c\n.txt"
        Move-Item "$s\Dossier A\b" "$s\B"
        Check 'déplacé' (Test-Path "$d\B\c\n.txt")
        Set-Content "$s\x" 'x'; Set-Content "$s\y" 'y'; Copy-Item "$s\x" "$s\Y" -Force
        Check 'remplacé' ((Get-Content "$d\y") -eq 'x')

        $date = [datetime]'2020-02-03 04:05:06'
        (Get-Item "$s\x").LastWriteTime = $date; (Get-Item "$s\x").CreationTime = $date
        Check 'date' ((Get-Item "$d\x").LastWriteTime -eq $date)
        Check 'création' ((Get-Item "$d\x").CreationTime -eq $date)
        1..1500 | % { [IO.File]::WriteAllText("$d\Dossier A\fichier numéro $_.txt", 'a' * $_) }
        $list = Get-ChildItem "$s\Dossier A"
        Check 'longue liste' ($list.Count -eq 1500)
        Check 'tailles' (($list | measure Length -Sum).Sum -eq 1125750)
        Check 'filtre' (@(Get-ChildItem "$s\Dossier A" -Filter '*numéro 14?.txt').Count -eq 10)
        Check 'place libre' (@(cmd /c "dir `"$s`"")[-1] -match '\d')

        $a = [IO.File]::Open("$s\x", 'Open', 'ReadWrite', 'None')
        Refused 'ouverture exclusive' { [IO.File]::OpenRead("$s\x").Close() }
        $a.Close()
        $a = [IO.File]::Open("$s\grand", 'Open', 'ReadWrite', 'ReadWrite')
        $b = [IO.File]::Open("$s\grand", 'Open', 'ReadWrite', 'ReadWrite')
        $a.Lock(10, 5); Refused 'verrou' { $b.Lock(12, 1) }
        $a.Unlock(10, 5); $b.Lock(12, 1); $b.Unlock(12, 1)
        $a.SetLength(1000); $a.Close(); $b.Close()
        Check 'taille' ((Get-Item "$d\grand").Length -eq 1000)

        Refused 'dossier plein' { [IO.Directory]::Delete("$s\B") }
        New-Item -ItemType Junction "$d\lien" -Target (Split-Path $d) | Out-Null
        Check 'lien fermé' (-not (Test-Path "$s\lien"))
        Check 'lien caché' ((Get-ChildItem $s).Name -notcontains 'lien')
        cmd /c rmdir "$d\lien"
        robocopy "$s\Dossier A" "$s\R" '*numéro 14*' /R:0 /W:0 /NFL /NDL /NJH /NJS | Out-Null
        Check 'robocopy' ($LASTEXITCODE -eq 1 -and (Get-ChildItem "$d\R").Count -eq 111)
        Get-ChildItem "$d\Dossier A" -Exclude '*numéro 7?.txt' | Remove-Item
        foreach ($name in 'B', 'R', 'Dossier A') { Remove-Item "$s\$name" -Recurse -Force }
        Remove-Item "$s\x", "$s\y", "$s\grand"
        Check 'vidé' (@(Get-ChildItem $d -Name).Count -eq 2)
        "#,
    );
}

#[test]
#[ignore = "utilise le client réseau de Windows"]
fn windows_cannot_change_a_read_only_folder() {
    run(
        "lecture-seule",
        ("localhost", 44572),
        true,
        r#"
        Check 'lecture' ([IO.File]::ReadAllText("$s\Été.txt") -eq 'bonjour du PC')
        Refused 'écriture' { [IO.File]::WriteAllText("$s\Été.txt", 'x') }
        Refused 'création' { [IO.File]::WriteAllText("$s\n", 'x') }
        Refused 'dossier' { [IO.Directory]::CreateDirectory("$s\n") }
        Refused 'suppression' { [IO.File]::Delete("$s\Été.txt") }
        Refused 'nom' { [IO.File]::Move("$s\Été.txt", "$s\z") }
        Refused 'date' { [IO.File]::SetLastWriteTime("$s\Été.txt", [datetime]'2020-01-01') }
        Check 'intact' (@(Get-ChildItem $d -Name) -eq 'Été.txt')
        "#,
    );
}
