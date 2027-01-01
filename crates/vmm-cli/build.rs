//! Compile le programme que Kernos propose aux VM Windows, pour l'embarquer.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../vmm-clipboard");
    println!("cargo::rerun-if-changed=../../Cargo.lock");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::env::var("OUT_DIR").unwrap();
    // Un dossier à part : celui du projet est verrouillé par la compilation en cours.
    let folder = Path::new(&out).join("agent");
    // Sans dépendre de Visual C++, absent d'un Windows neuf.
    let mut flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    if !flags.is_empty() {
        flags.push('\u{1f}');
    }
    flags.push_str("-Ctarget-feature=+crt-static");
    let status = Command::new(std::env::var("CARGO").unwrap())
        .args(["build", "--release", "--offline", "--quiet"])
        .args(["--package", "vmm-clipboard", "--bin", "kernos-agent"])
        .arg("--target-dir")
        .arg(&folder)
        .env("CARGO_ENCODED_RUSTFLAGS", flags)
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "s")
        .env("CARGO_PROFILE_RELEASE_PANIC", "abort")
        .env("CARGO_PROFILE_RELEASE_LTO", "fat")
        // Celui de clippy, le cas échéant : il ne produirait pas de programme.
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .status()
        .expect("cargo introuvable");
    assert!(status.success(), "compilation de kernos-agent impossible");
    std::fs::copy(
        folder.join("release/kernos-agent.exe"),
        Path::new(&out).join("agent.exe"),
    )
    .expect("copie de kernos-agent.exe");
}
