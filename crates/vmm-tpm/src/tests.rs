//! Une seule puce par programme : tout se suit dans un même test.

use std::sync::{Arc, Mutex};

use super::*;

const NO_SESSIONS: u16 = 0x8001;
const SESSIONS: u16 = 0x8002;
/// Autorisation par un mot de passe vide.
const EMPTY_PASSWORD: [u8; 13] = [0, 0, 0, 9, 0x40, 0, 0, 9, 0, 0, 0, 0, 0];
const OWNER: u32 = 0x4000_0001;

const STARTUP: u32 = 0x144;
const SHUTDOWN: u32 = 0x145;
const SELF_TEST: u32 = 0x143;
const GET_RANDOM: u32 = 0x17B;
const PCR_EXTEND: u32 = 0x182;
const PCR_READ: u32 = 0x17E;
const CREATE_PRIMARY: u32 = 0x131;
const EVICT_CONTROL: u32 = 0x120;
const FLUSH_CONTEXT: u32 = 0x165;
const READ_PUBLIC: u32 = 0x173;
const SIGN: u32 = 0x15D;
const VERIFY_SIGNATURE: u32 = 0x177;
const RSA_ENCRYPT: u32 = 0x174;
const RSA_DECRYPT: u32 = 0x159;
const HASH_SEQUENCE_START: u32 = 0x186;
const SEQUENCE_UPDATE: u32 = 0x15C;
const SEQUENCE_COMPLETE: u32 = 0x13E;

const RSA: u16 = 0x0001;
const AES: u16 = 0x0006;
const SHA256: u16 = 0x000B;
const NULL: u16 = 0x0010;
const RSAES: u16 = 0x0015;
const RSASSA: u16 = 0x0014;
const ECDSA: u16 = 0x0018;
const ECC: u16 = 0x0023;
const CFB: u16 = 0x0043;

fn shorts(values: &[u16]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn sized(data: &[u8]) -> Vec<u8> {
    [&(data.len() as u16).to_be_bytes(), data].concat()
}

/// Code et contenu de la réponse.
fn send(tpm: &mut Tpm, tag: u16, code: u32, body: &[&[u8]]) -> (u32, Vec<u8>) {
    let body = body.concat();
    let size = (HEADER + body.len()) as u32;
    let request = [
        &tag.to_be_bytes()[..],
        &size.to_be_bytes(),
        &code.to_be_bytes(),
        &body,
    ]
    .concat();
    let response = tpm.execute(&request).unwrap();
    let word = |at: usize| u32::from_be_bytes(response[at..at + 4].try_into().unwrap());
    assert_eq!(word(2) as usize, response.len());
    (word(6), response[HEADER..].to_vec())
}

fn run(tpm: &mut Tpm, tag: u16, code: u32, body: &[&[u8]]) -> Vec<u8> {
    // La première clé utilisée après un démarrage le fait d'abord noter.
    const RETRY: u32 = 0x922;
    let (mut result, mut response) = send(tpm, tag, code, body);
    if result == RETRY {
        (result, response) = send(tpm, tag, code, body);
    }
    assert_eq!(result, 0, "commande {code:#x} : erreur {result:#x}");
    response
}

/// Crée une clé dont `kind` décrit les paramètres, et renvoie son identifiant.
fn create_primary(tpm: &mut Tpm, attributes: u32, kind: u16, parameters: &[u8]) -> [u8; 4] {
    let public = [
        &shorts(&[kind, SHA256])[..],
        &attributes.to_be_bytes(),
        &[0, 0],
        parameters,
    ]
    .concat();
    let response = run(
        tpm,
        SESSIONS,
        CREATE_PRIMARY,
        &[
            &OWNER.to_be_bytes(),
            &EMPTY_PASSWORD,
            &sized(&[0, 0, 0, 0]),
            &sized(&public),
            &[0, 0],
            &[0; 4],
        ],
    );
    response[..4].try_into().unwrap()
}

fn pcr(tpm: &mut Tpm, index: usize) -> Vec<u8> {
    let mut bits = [0; 3];
    bits[index / 8] |= 1 << (index % 8);
    let selection = [&[0, 0, 0, 1][..], &shorts(&[SHA256]), &[3], &bits].concat();
    let response = run(tpm, NO_SESSIONS, PCR_READ, &[&selection]);
    response[response.len() - 32..].to_vec()
}

fn extend(tpm: &mut Tpm, index: u32) {
    let digest = [&[0, 0, 0, 1][..], &shorts(&[SHA256]), &[7; 32]].concat();
    let handle = index.to_be_bytes();
    run(
        tpm,
        SESSIONS,
        PCR_EXTEND,
        &[&handle, &EMPTY_PASSWORD, &digest],
    );
}

/// Fausse les adresses du programme, comme si un autre reprenait la pause.
fn move_addresses(state: &mut [u8]) {
    unsafe extern "C" {
        fn CryptGetHashDef(algorithm: u16) -> usize;
    }
    // SAFETY: cette fonction ne fait que lire une constante.
    let address = unsafe { CryptGetHashDef(SHA256) }.to_le_bytes();
    let mut found = 0;
    for start in 0..state.len() - 8 {
        if state[start..start + 8] == address {
            state[start..start + 8].fill(0xEE);
            found += 1;
        }
    }
    assert_eq!(found, 1);
}

#[test]
fn a_chip_works_and_remembers() {
    let saved = Arc::new(Mutex::new(Vec::new()));
    let copy = saved.clone();
    let save: Save = Box::new(move |memory| *copy.lock().unwrap() = memory.to_vec());
    let mut tpm = Tpm::new(None, save).unwrap();
    assert!(Tpm::new(None, Box::new(|_| {})).is_err(), "une seule puce");

    // Avant Startup, tout est refusé.
    assert_eq!(send(&mut tpm, NO_SESSIONS, GET_RANDOM, &[&[0, 8]]).0, 0x100);
    run(&mut tpm, NO_SESSIONS, STARTUP, &[&[0, 0]]);
    // Vérifie toutes ses fonctions, avec des résultats connus.
    run(&mut tpm, NO_SESSIONS, SELF_TEST, &[&[1]]);
    let random = |tpm: &mut Tpm| run(tpm, NO_SESSIONS, GET_RANDOM, &[&[0, 16]]);
    assert_ne!(random(&mut tpm), random(&mut tpm));

    extend(&mut tpm, 7);
    let measured = pcr(&mut tpm, 7);
    assert_ne!(measured, [0; 32]);

    // Clé de chiffrement permanente, comme celle que Windows crée d'abord.
    const STORAGE: u32 = 0x0003_0472;
    let storage = [&shorts(&[AES, 128, CFB, NULL, 2048])[..], &[0; 4], &[0, 0]].concat();
    let key = create_primary(&mut tpm, STORAGE, RSA, &storage);
    let persistent = 0x8100_0001_u32.to_be_bytes();
    let owner = OWNER.to_be_bytes();
    run(
        &mut tpm,
        SESSIONS,
        EVICT_CONTROL,
        &[&owner, &key, &EMPTY_PASSWORD, &persistent],
    );
    run(&mut tpm, NO_SESSIONS, FLUSH_CONTEXT, &[&key]);
    let public = run(&mut tpm, NO_SESSIONS, READ_PUBLIC, &[&persistent]);

    // Signatures.
    const SIGNING: u32 = 0x0004_0072;
    let curve_p256 = shorts(&[NULL, ECDSA, SHA256, 3, NULL, 0, 0]);
    let rsa = [&shorts(&[NULL, RSASSA, SHA256, 2048])[..], &[0; 4], &[0, 0]].concat();
    for (kind, parameters) in [(ECC, &curve_p256), (RSA, &rsa)] {
        let key = create_primary(&mut tpm, SIGNING, kind, parameters);
        let digest = sized(&[5; 32]);
        // Schéma de la clé, et pas de ticket.
        let ticket = [
            &shorts(&[0x8024])[..],
            &0x4000_0007_u32.to_be_bytes(),
            &[0, 0],
        ]
        .concat();
        let body: [&[u8]; 5] = [&key, &EMPTY_PASSWORD, &digest, &shorts(&[NULL]), &ticket];
        let signed = run(&mut tpm, SESSIONS, SIGN, &body);
        let len = u32::from_be_bytes(signed[..4].try_into().unwrap()) as usize;
        let signature = &signed[4..4 + len];
        let verify = |tpm: &mut Tpm, digest: &[u8]| {
            send(
                tpm,
                NO_SESSIONS,
                VERIFY_SIGNATURE,
                &[&key, digest, signature],
            )
            .0
        };
        assert_eq!(verify(&mut tpm, &digest), 0);
        assert_ne!(verify(&mut tpm, &sized(&[6; 32])), 0);
        run(&mut tpm, NO_SESSIONS, FLUSH_CONTEXT, &[&key]);
    }

    // Chiffrement, avec une pause au milieu d'un calcul d'empreinte.
    const DECRYPTING: u32 = 0x0002_0072;
    let rsa = [&shorts(&[NULL, RSAES, 2048])[..], &[0; 4], &[0, 0]].concat();
    let key = create_primary(&mut tpm, DECRYPTING, RSA, &rsa);
    let body: [&[u8]; 4] = [&key, &sized(b"secret"), &shorts(&[NULL]), &[0, 0]];
    let encrypted = run(&mut tpm, NO_SESSIONS, RSA_ENCRYPT, &body);
    let hash = [&[0, 0][..], &shorts(&[SHA256])].concat();
    let sequence = run(&mut tpm, NO_SESSIONS, HASH_SEQUENCE_START, &[&hash]);
    let body: [&[u8]; 3] = [&sequence, &EMPTY_PASSWORD, &sized(b"ab")];
    run(&mut tpm, SESSIONS, SEQUENCE_UPDATE, &body);

    let mut state = tpm.pause();
    move_addresses(&mut state);
    drop(tpm);
    let mut tpm = Tpm::new(None, Box::new(|_| {})).unwrap();
    assert_eq!(tpm.resume(&state[..99]), Err(Error::InvalidMemory));
    tpm.resume(&state).unwrap();
    assert_eq!(pcr(&mut tpm, 7), measured);
    let body: [&[u8]; 4] = [
        &sequence,
        &EMPTY_PASSWORD,
        &sized(b"c"),
        &0x4000_0007_u32.to_be_bytes(),
    ];
    let digest = run(&mut tpm, SESSIONS, SEQUENCE_COMPLETE, &body);
    use sha2::Digest;
    assert_eq!(digest[6..38], sha2::Sha256::digest(b"abc")[..]);
    let body: [&[u8]; 5] = [&key, &EMPTY_PASSWORD, &encrypted, &shorts(&[NULL]), &[0, 0]];
    let decrypted = run(&mut tpm, SESSIONS, RSA_DECRYPT, &body);
    assert_eq!(decrypted[6..12], *b"secret");

    // Des messages absurdes ne font que donner une erreur.
    assert_eq!(tpm.execute(&[]), None);
    assert_eq!(tpm.execute(&[0x80, 1, 0, 0, 0, 200, 0, 0, 1, 0x44]), None);
    for code in 0x11F..0x1A0 {
        send(&mut tpm, NO_SESSIONS, code, &[&[0xFF; 60]]);
        send(
            &mut tpm,
            SESSIONS,
            code,
            &[&owner, &EMPTY_PASSWORD, &[1; 40]],
        );
    }
    run(&mut tpm, NO_SESSIONS, SHUTDOWN, &[&[0, 0]]);
    drop(tpm);

    // Le lendemain : la clé est restée, les mesures sont reparties de zéro.
    let memory = saved.lock().unwrap().clone();
    let mut tpm = Tpm::new(Some(memory), Box::new(|_| {})).unwrap();
    run(&mut tpm, NO_SESSIONS, STARTUP, &[&[0, 0]]);
    assert_eq!(
        run(&mut tpm, NO_SESSIONS, READ_PUBLIC, &[&persistent]),
        public
    );
    assert_eq!(pcr(&mut tpm, 7), [0; 32]);
    drop(tpm);
    let wrong = Tpm::new(Some(vec![0; 9]), Box::new(|_| {})).err();
    assert_eq!(wrong, Some(Error::InvalidMemory));
}
