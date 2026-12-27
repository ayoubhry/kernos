//! AES, un bloc à la fois. Le TPM copie et enregistre ses clés : elles restent de
//! simples octets, préparés à chaque usage.

use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes256, Block};

/// Même disposition que `KERNOS_AES_KEY` dans `TpmToOsslSym.h`.
#[repr(C)]
pub struct Key {
    bits: u32,
    bytes: [u8; 32],
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kernos_aes_set_key(bytes: *const u8, bits: u32, key: *mut Key) -> i32 {
    let len = bits.min(256) as usize / 8;
    let mut value = Key {
        bits,
        bytes: [0; 32],
    };
    // SAFETY: le TPM donne une clé de `bits` bits, et la place d'une `Key`.
    unsafe {
        value.bytes[..len].copy_from_slice(crate::slice(bytes, len));
        key.write(value);
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kernos_aes_encrypt(from: *const u8, to: *mut u8, key: *const Key) {
    // SAFETY: `kernos_aes_set_key` a rempli `key` ; les blocs font 16 octets, et
    // peuvent être les mêmes.
    unsafe {
        let mut block = Block::from(from.cast::<[u8; 16]>().read());
        let key = &*key;
        match key.bits {
            256 => Aes256::new(&key.bytes.into()).encrypt_block(&mut block),
            _ => Aes128::new(&first_half(key).into()).encrypt_block(&mut block),
        }
        to.cast::<[u8; 16]>().write(block.into());
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn kernos_aes_decrypt(from: *const u8, to: *mut u8, key: *const Key) {
    // SAFETY: idem.
    unsafe {
        let mut block = Block::from(from.cast::<[u8; 16]>().read());
        let key = &*key;
        match key.bits {
            256 => Aes256::new(&key.bytes.into()).decrypt_block(&mut block),
            _ => Aes128::new(&first_half(key).into()).decrypt_block(&mut block),
        }
        to.cast::<[u8; 16]>().write(block.into());
    }
}

fn first_half(key: &Key) -> [u8; 16] {
    *key.bytes.first_chunk().expect("16 est plus petit que 32")
}
