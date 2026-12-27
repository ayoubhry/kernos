//! Empreintes. L'état est une simple suite d'octets : le TPM le copie, l'enregistre et
//! le relit à sa guise.

/// Même disposition que `KERNOS_HASH` dans `TpmToOsslHash.h`.
#[repr(C)]
pub struct State {
    words: [u64; 8],
    /// Octets reçus ; ceux du dernier bloc, incomplet, attendent dans `block`.
    length: u64,
    block: [u8; 128],
}

trait Algorithm {
    const START: [u64; 8];
    const BLOCK: usize;
    /// Taille de l'empreinte et de ses mots, en octets.
    const DIGEST: usize;
    const WORD: usize;

    fn compress(words: &mut [u64; 8], block: &[u8; 128]);
}

fn narrow<const N: usize>(words: &[u64; 8]) -> [u32; N] {
    std::array::from_fn(|i| words[i] as u32)
}

fn widen<const N: usize>(narrow: [u32; N], words: &mut [u64; 8]) {
    for (word, value) in words.iter_mut().zip(narrow) {
        *word = value.into();
    }
}

fn half(block: &[u8; 128]) -> [u8; 64] {
    *block.first_chunk().expect("64 est plus petit que 128")
}

struct Sha1;

impl Algorithm for Sha1 {
    const START: [u64; 8] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
        0,
        0,
        0,
    ];
    const BLOCK: usize = 64;
    const DIGEST: usize = 20;
    const WORD: usize = 4;

    fn compress(words: &mut [u64; 8], block: &[u8; 128]) {
        let mut state = narrow::<5>(words);
        sha1::block_api::compress(&mut state, &[half(block)]);
        widen(state, words);
    }
}

struct Sha256;

impl Algorithm for Sha256 {
    const START: [u64; 8] = [
        0x6A09_E667,
        0xBB67_AE85,
        0x3C6E_F372,
        0xA54F_F53A,
        0x510E_527F,
        0x9B05_688C,
        0x1F83_D9AB,
        0x5BE0_CD19,
    ];
    const BLOCK: usize = 64;
    const DIGEST: usize = 32;
    const WORD: usize = 4;

    fn compress(words: &mut [u64; 8], block: &[u8; 128]) {
        let mut state = narrow::<8>(words);
        sha2::block_api::compress256(&mut state, &[half(block)]);
        widen(state, words);
    }
}

struct Sha384;

impl Algorithm for Sha384 {
    const START: [u64; 8] = [
        0xCBBB_9D5D_C105_9ED8,
        0x629A_292A_367C_D507,
        0x9159_015A_3070_DD17,
        0x152F_ECD8_F70E_5939,
        0x6733_2667_FFC0_0B31,
        0x8EB4_4A87_6858_1511,
        0xDB0C_2E0D_64F9_8FA7,
        0x47B5_481D_BEFA_4FA4,
    ];
    const BLOCK: usize = 128;
    const DIGEST: usize = 48;
    const WORD: usize = 8;

    fn compress(words: &mut [u64; 8], block: &[u8; 128]) {
        sha2::block_api::compress512(words, &[*block]);
    }
}

impl State {
    fn start<A: Algorithm>(&mut self) {
        *self = Self {
            words: A::START,
            length: 0,
            block: [0; 128],
        };
    }

    fn update<A: Algorithm>(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            // `length` peut venir d'un état que la VM a relu : tout reste dans le bloc.
            let used = (self.length % A::BLOCK as u64) as usize;
            let (part, rest) = data.split_at(data.len().min(A::BLOCK - used));
            self.block[used..used + part.len()].copy_from_slice(part);
            self.length = self.length.wrapping_add(part.len() as u64);
            if used + part.len() == A::BLOCK {
                A::compress(&mut self.words, &self.block);
            }
            data = rest;
        }
    }

    fn finish<A: Algorithm>(&mut self) -> [u8; 64] {
        let bits = self.length.wrapping_mul(8);
        self.update::<A>(&[0x80]);
        // La longueur occupe deux mots du calcul, à la fin du dernier bloc.
        while self.length % A::BLOCK as u64 != (A::BLOCK - 2 * A::WORD) as u64 {
            self.update::<A>(&[0]);
        }
        self.update::<A>(&[0; 8][..2 * A::WORD - 8]);
        self.update::<A>(&bits.to_be_bytes());
        let mut digest = [0; 64];
        for (target, word) in digest.chunks_mut(A::WORD).zip(self.words) {
            target.copy_from_slice(&word.to_be_bytes()[8 - A::WORD..]);
        }
        digest
    }
}

macro_rules! export {
    ($algorithm:ty, $start:ident, $data:ident, $end:ident) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $start(state: *mut State) {
            // SAFETY: le TPM donne un état de cette taille, à lui seul.
            unsafe { (*state).start::<$algorithm>() };
        }

        #[unsafe(no_mangle)]
        unsafe extern "C" fn $data(state: *mut State, data: *const u8, len: usize) {
            // SAFETY: idem, et `data` désigne `len` octets lisibles, sauf s'il est nul.
            unsafe { (*state).update::<$algorithm>(crate::slice(data, len)) };
        }

        #[unsafe(no_mangle)]
        unsafe extern "C" fn $end(digest: *mut u8, state: *mut State) {
            const LEN: usize = <$algorithm>::DIGEST;
            // SAFETY: idem, et `digest` a la place d'une empreinte.
            unsafe {
                let value = (*state).finish::<$algorithm>();
                digest.copy_from_nonoverlapping(value.as_ptr(), LEN);
            }
        }
    };
}

export!(Sha1, kernos_sha1_start, kernos_sha1_data, kernos_sha1_end);
export!(
    Sha256,
    kernos_sha256_start,
    kernos_sha256_data,
    kernos_sha256_end
);
export!(
    Sha384,
    kernos_sha384_start,
    kernos_sha384_data,
    kernos_sha384_end
);

#[cfg(test)]
mod tests {
    use sha2::Digest;

    use super::*;

    fn ours<A: Algorithm>(data: &[u8], part: usize) -> Vec<u8> {
        let mut state = State {
            words: [0; 8],
            length: 0,
            block: [0; 128],
        };
        state.start::<A>();
        data.chunks(part).for_each(|data| state.update::<A>(data));
        state.finish::<A>()[..A::DIGEST].to_vec()
    }

    #[test]
    fn digests_match_the_standard() {
        let data: Vec<u8> = (0..700).map(|i| (i * 7) as u8).collect();
        for len in 0..data.len() {
            let data = &data[..len];
            assert_eq!(ours::<Sha1>(data, 7), sha1::Sha1::digest(data)[..]);
            assert_eq!(ours::<Sha256>(data, 100), sha2::Sha256::digest(data)[..]);
            assert_eq!(ours::<Sha384>(data, 129), sha2::Sha384::digest(data)[..]);
        }
    }
}
