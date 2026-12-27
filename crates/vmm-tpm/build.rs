//! Compile l'implémentation de référence de Microsoft (`vendor`), sans modifier ses
//! calculs : ceux qu'elle confie à OpenSSL sont dans `src`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=glue");
    println!("cargo::rerun-if-changed=vendor");
    let mut sources = vec![PathBuf::from("glue/run.c"), "glue/resume.c".into()];
    find_sources(Path::new("vendor/src"), &mut sources).expect("lecture de vendor");
    sources.sort();
    cc::Build::new()
        .files(sources)
        // Avant ceux de Microsoft : ils y remplacent les en-têtes d'OpenSSL.
        .include("glue")
        .include("vendor/include")
        .include("vendor/include/prototypes")
        // Petit-boutiste.
        .define("_X86_", "")
        .define("SIMULATION", "NO")
        .define("CERTIFYX509_DEBUG", "NO")
        .define("MANUFACTURER", "\"KRNS\"")
        .define("VENDOR_STRING_1", "\"Kern\"")
        .define("VENDOR_STRING_2", "\"os\\0\\0\"")
        .define("VENDOR_STRING_3", "\"vTPM\"")
        .define("VENDOR_STRING_4", "\"\\0\\0\\0\\0\"")
        .define("FIRMWARE_V1", "0x00010000")
        .define("FIRMWARE_V2", "0x00000000")
        .define("NV_MEMORY_SIZE", "0x8000")
        // Trop lent sans optimisation, même pour les tests.
        .opt_level(2)
        .warnings(false)
        .extra_warnings(false)
        .flag_if_supported("/wd4090")
        .flag_if_supported("/wd4028")
        .flag_if_supported("/wd4030")
        .compile("kernos_tpm");
}

fn find_sources(folder: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            find_sources(&path, found)?;
        } else if path.extension().is_some_and(|kind| kind == "c") {
            found.push(path);
        }
    }
    Ok(())
}
