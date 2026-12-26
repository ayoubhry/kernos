//! Ouverture de session NTLMv2, dans son enveloppe SPNEGO.
//!
//! Seule la VM atteint ce serveur : le mot de passe est connu de tous et ne
//! protège rien. Mais Windows refuse un partage qui n'en demande pas.

use std::hash::{BuildHasher, RandomState};
use std::time::SystemTime;

use hmac::{Hmac, KeyInit, Mac};
use md5::Md5;

use crate::USER;
use crate::wire::{Input, Output, utf16};

/// MD4 du mot de passe, « kernos », en UTF-16.
pub const PASSWORD_HASH: [u8; 16] = [
    0xF9, 0x86, 0xF4, 0x01, 0xED, 0xB3, 0x15, 0xBC, 0xC9, 0x45, 0xD8, 0x4C, 0x15, 0xB9, 0x6B, 0x14,
];
const SIGNATURE: &[u8] = b"NTLMSSP\0";
/// UNICODE, REQUEST_TARGET, SIGN, NTLM, ALWAYS_SIGN, TARGET_TYPE_SERVER,
/// EXTENDED_SESSIONSECURITY, TARGET_INFO, 128 et 56 bits.
const FLAGS: u32 = 0xA08A_8215;
/// 1.3.6.1.4.1.311.2.2.10
const NTLM: [u8; 12] = [6, 10, 0x2B, 6, 1, 4, 1, 0x82, 0x37, 2, 2, 10];
/// 1.3.6.1.5.5.2
const SPNEGO: [u8; 8] = [6, 6, 0x2B, 6, 1, 5, 5, 2];

/// Élément DER.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let mut out = vec![tag];
    match content.len() {
        len @ ..0x80 => out.push(len as u8),
        len => out.extend([0x82, (len >> 8) as u8, len as u8]),
    }
    out.extend(content);
    out
}

/// Annonce que seul NTLM est accepté.
pub fn offer() -> Vec<u8> {
    let mechanisms = der(0xA0, &[&der(0x30, &[&NTLM])]);
    let init = der(0xA0, &[&der(0x30, &[&mechanisms])]);
    der(0x60, &[&SPNEGO, &init])
}

/// Réponse intermédiaire, qui contient le défi.
pub fn ask(challenge: &[u8]) -> Vec<u8> {
    let state = der(0xA0, &[&[10, 1, 1]]);
    let mechanism = der(0xA1, &[&NTLM]);
    let token = der(0xA2, &[&der(4, &[challenge])]);
    der(0xA1, &[&der(0x30, &[&state, &mechanism, &token])])
}

pub fn accept() -> Vec<u8> {
    der(0xA1, &[&der(0x30, &[&der(0xA0, &[&[10, 1, 0]])])])
}

/// Linux se passe d'enveloppe, et attend une réponse qui n'en a pas non plus.
pub fn is_bare(blob: &[u8]) -> bool {
    blob.starts_with(SIGNATURE)
}

/// Message NTLM contenu dans l'enveloppe, et son numéro.
pub fn message(blob: &[u8]) -> Option<(Input<'_>, u32)> {
    let at = blob.windows(8).position(|bytes| bytes == SIGNATURE)?;
    let message = Input(&blob[at..]);
    Some((message, message.u32(8).ok()?))
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    for chunk in bytes.chunks_mut(8) {
        let word = RandomState::new().hash_one(0).to_le_bytes();
        chunk.copy_from_slice(&word[..chunk.len()]);
    }
    bytes
}

pub fn challenge(secret: [u8; 8]) -> Vec<u8> {
    let name = utf16("KERNOS");
    let mut info = Output::default();
    // Noms NetBIOS du domaine et du PC, puis noms DNS, puis l'heure.
    for kind in 1..=4 {
        info.u16(kind).u16(name.len() as u16).bytes(&name);
    }
    info.u16(7).u16(8).time(SystemTime::now()).u32(0);
    let (name_at, info_at) = (56, 56 + name.len());
    let mut out = Output::default();
    out.bytes(SIGNATURE).u32(2);
    out.u16(name.len() as u16).u16(name.len() as u16);
    out.u32(name_at).u32(FLAGS).bytes(&secret).u64(0);
    out.u16(info.0.len() as u16).u16(info.0.len() as u16);
    // Version : Windows 10, NTLM 15.
    out.u32(info_at as u32).bytes(&[10, 0, 0, 0, 0, 0, 0, 15]);
    out.bytes(&name).bytes(&info.0);
    out.0
}

fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut mac = Hmac::<Md5>::new_from_slice(key).expect("toute longueur convient");
    parts.iter().for_each(|part| mac.update(part));
    mac.finalize().into_bytes().into()
}

/// Clé de la session, si le nom et le mot de passe sont les bons.
pub fn check(message: Input, secret: [u8; 8]) -> Option<[u8; 16]> {
    let field = |at| {
        let (len, offset) = (message.u16(at).ok()?, message.u32(at + 4).ok()?);
        Some((offset as usize, len as usize))
    };
    let text = |at| field(at).and_then(|(offset, len)| message.text(offset, len).ok());
    let (domain, user) = (text(28)?, text(36)?);
    let (offset, len) = field(20)?;
    let (proof, rest) = message.bytes(offset, len).ok()?.split_at_checked(16)?;
    if !user.eq_ignore_ascii_case(USER) {
        return None;
    }
    let owner = utf16(&(user.to_uppercase() + &domain));
    let key = hmac_md5(&PASSWORD_HASH, &[&owner]);
    let expected = hmac_md5(&key, &[&secret, rest]);
    (expected == proof).then(|| hmac_md5(&key, &[proof]))
}

/// Réponse d'un client au défi, sans enveloppe, et la clé qu'il en tire.
#[cfg(test)]
pub fn respond(user: &str, password_hash: &[u8; 16], secret: [u8; 8]) -> (Vec<u8>, [u8; 16]) {
    let rest = [1; 28];
    let key = hmac_md5(password_hash, &[&utf16(&user.to_uppercase())]);
    let proof = hmac_md5(&key, &[&secret, &rest]);
    let user = utf16(user);
    let mut out = Output::default();
    out.bytes(SIGNATURE).u32(3).u64(0);
    out.u16(44).u16(44).u32(64).u64(0);
    out.u16(user.len() as u16).u16(user.len() as u16).u32(108);
    out.bytes(&[0; 20]);
    out.bytes(&proof).bytes(&rest).bytes(&user);
    (out.0, hmac_md5(&key, &[&proof]))
}
