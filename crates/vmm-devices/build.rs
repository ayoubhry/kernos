//! Compile le pilote UEFI de l'écran (`rom/gop.rs`).
//!
//! UEFI et Windows partagent format d'exécutable et convention d'appel : la
//! chaîne de compilation de l'hôte suffit, sans cible Rust à installer.

use std::path::Path;
use std::process::Command;

fn main() {
    const SOURCE: &str = "rom/gop.rs";
    println!("cargo::rerun-if-changed={SOURCE}");
    println!("cargo::rerun-if-changed=build.rs");
    let host = std::env::var("HOST").unwrap();
    assert!(
        host == "x86_64-pc-windows-msvc",
        "le pilote UEFI ne se compile pour l'instant que sous Windows x86_64 (MSVC)"
    );

    let output = Path::new(&std::env::var("OUT_DIR").unwrap()).join("gop.efi");
    let status = Command::new(std::env::var("RUSTC").unwrap())
        .args([
            "--crate-type=bin",
            "--edition=2024",
            "-Dwarnings",
            "-Copt-level=s",
            "-Cpanic=abort",
            "-Cdebuginfo=0",
            "-Cstrip=symbols",
        ])
        .args(
            [
                "/SUBSYSTEM:EFI_BOOT_SERVICE_DRIVER",
                "/ENTRY:efi_main",
                "/NODEFAULTLIB",
                "/MANIFEST:NO",
                // Refusé pour l'UEFI, alors que rustc le demande toujours.
                "/NXCOMPAT:NO",
            ]
            .map(|argument| format!("-Clink-arg={argument}")),
        )
        .arg("-o")
        .arg(&output)
        .arg(SOURCE)
        .status()
        .expect("rustc introuvable");
    assert!(status.success(), "compilation de {SOURCE} impossible");
}
