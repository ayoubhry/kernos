//! Firmware UEFI fourni avec Kernos, produit par `scripts/build-firmware.sh`.

use miniz_oxide::inflate::decompress_to_vec;

/// Où le firmware cherche les clés du démarrage sécurisé.
pub const KEYS_ADDR: u64 = 0xFFC0_0000;

/// À donner à [`crate::Machine::load_firmware`].
pub fn firmware() -> Vec<u8> {
    unpack(include_bytes!("../firmware/uefi.deflate"))
}

/// Variables UEFI avec les clés de Microsoft, et donc le démarrage sécurisé actif.
pub fn secure_boot_keys() -> Vec<u8> {
    unpack(include_bytes!("../firmware/cles.deflate"))
}

fn unpack(packed: &[u8]) -> Vec<u8> {
    decompress_to_vec(packed).expect("fichier compris dans le programme")
}
