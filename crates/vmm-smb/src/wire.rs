//! Lecture et écriture des messages. Tout vient de l'invité : chaque accès est
//! vérifié.

use std::time::{Duration, SystemTime};

use vmm_devices::share::Errno;

/// Code d'erreur de Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status(pub u32);

impl Status {
    pub const OK: Self = Self(0);
    pub const BUFFER_OVERFLOW: Self = Self(0x8000_0005);
    pub const NO_MORE_FILES: Self = Self(0x8000_0006);
    pub const INFO_LENGTH_MISMATCH: Self = Self(0xC000_0004);
    pub const INVALID_CLASS: Self = Self(0xC000_0003);
    pub const INVALID: Self = Self(0xC000_000D);
    pub const NO_SUCH_FILE: Self = Self(0xC000_000F);
    pub const INVALID_REQUEST: Self = Self(0xC000_0010);
    pub const END_OF_FILE: Self = Self(0xC000_0011);
    pub const MORE_PROCESSING: Self = Self(0xC000_0016);
    pub const ACCESS_DENIED: Self = Self(0xC000_0022);
    pub const BUFFER_TOO_SMALL: Self = Self(0xC000_0023);
    pub const NAME_INVALID: Self = Self(0xC000_0033);
    pub const NOT_FOUND: Self = Self(0xC000_0034);
    pub const EXISTS: Self = Self(0xC000_0035);
    pub const PATH_NOT_FOUND: Self = Self(0xC000_003A);
    pub const SHARING_VIOLATION: Self = Self(0xC000_0043);
    pub const LOCK_REFUSED: Self = Self(0xC000_0055);
    pub const DELETE_PENDING: Self = Self(0xC000_0056);
    pub const LOGON_FAILURE: Self = Self(0xC000_006D);
    pub const DISK_FULL: Self = Self(0xC000_007F);
    pub const NO_RESOURCES: Self = Self(0xC000_009A);
    pub const WRITE_PROTECTED: Self = Self(0xC000_00A2);
    pub const IS_A_DIRECTORY: Self = Self(0xC000_00BA);
    pub const NOT_SUPPORTED: Self = Self(0xC000_00BB);
    pub const NO_SUCH_TREE: Self = Self(0xC000_00C9);
    pub const NO_SUCH_SHARE: Self = Self(0xC000_00CC);
    pub const NOT_EMPTY: Self = Self(0xC000_0101);
    pub const NOT_A_DIRECTORY: Self = Self(0xC000_0103);
    pub const TOO_MANY_FILES: Self = Self(0xC000_011F);
    pub const CANNOT_DELETE: Self = Self(0xC000_0121);
    pub const FILE_CLOSED: Self = Self(0xC000_0128);
    pub const NO_DFS: Self = Self(0xC000_019C);
    pub const NO_SUCH_SESSION: Self = Self(0xC000_0203);
    pub const IO: Self = Self(0xC000_0185);

    /// La réponse n'a pas de contenu.
    pub fn is_error(self) -> bool {
        self.0 >> 30 == 3 && self != Self::MORE_PROCESSING || self == Self::NO_MORE_FILES
    }
}

impl From<Errno> for Status {
    fn from(error: Errno) -> Self {
        match error {
            Errno::NOT_FOUND => Self::NOT_FOUND,
            Errno::NOT_PERMITTED | Errno::ACCESS => Self::ACCESS_DENIED,
            Errno::BUSY => Self::SHARING_VIOLATION,
            Errno::EXISTS => Self::EXISTS,
            Errno::NOT_A_DIRECTORY => Self::NOT_A_DIRECTORY,
            Errno::IS_A_DIRECTORY => Self::IS_A_DIRECTORY,
            Errno::INVALID | Errno::NAME_TOO_LONG => Self::NAME_INVALID,
            Errno::TOO_MANY_FILES => Self::TOO_MANY_FILES,
            Errno::NO_SPACE => Self::DISK_FULL,
            Errno::READ_ONLY => Self::WRITE_PROTECTED,
            Errno::NOT_EMPTY => Self::NOT_EMPTY,
            Errno::BAD_HANDLE => Self::FILE_CLOSED,
            _ => Self::IO,
        }
    }
}

pub type Result<T> = std::result::Result<T, Status>;

/// Message reçu ; les positions partent de son début.
#[derive(Clone, Copy)]
pub struct Input<'a>(pub &'a [u8]);

impl<'a> Input<'a> {
    pub fn bytes(self, at: usize, len: usize) -> Result<&'a [u8]> {
        let end = at.checked_add(len).ok_or(Status::INVALID)?;
        self.0.get(at..end).ok_or(Status::INVALID)
    }

    pub fn array<const N: usize>(self, at: usize) -> Result<[u8; N]> {
        let bytes = self.bytes(at, N)?;
        bytes.try_into().map_err(|_| Status::INVALID)
    }

    pub fn u8(self, at: usize) -> Result<u8> {
        self.array(at).map(|[byte]| byte)
    }

    pub fn u16(self, at: usize) -> Result<u16> {
        self.array(at).map(u16::from_le_bytes)
    }

    pub fn u32(self, at: usize) -> Result<u32> {
        self.array(at).map(u32::from_le_bytes)
    }

    pub fn u64(self, at: usize) -> Result<u64> {
        self.array(at).map(u64::from_le_bytes)
    }

    /// Texte UTF-16 de `len` octets.
    pub fn text(self, at: usize, len: usize) -> Result<String> {
        if len == 0 {
            return Ok(String::new());
        }
        let bytes = self.bytes(at, len)?;
        let units = bytes.chunks(2).map(|pair| match *pair {
            [low, high] => Ok(u16::from_le_bytes([low, high])),
            _ => Err(Status::INVALID),
        });
        let units = units.collect::<Result<Vec<_>>>()?;
        String::from_utf16(&units).map_err(|_| Status::NAME_INVALID)
    }
}

pub fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Message en construction.
#[derive(Default)]
pub struct Output(pub Vec<u8>);

impl Output {
    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.bytes(&[value])
    }

    pub fn u16(&mut self, value: u16) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.bytes(&value.to_le_bytes())
    }

    pub fn time(&mut self, time: SystemTime) -> &mut Self {
        self.u64(to_filetime(time))
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend(bytes);
        self
    }

    pub fn set_u32(&mut self, at: usize, value: u32) {
        self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub fn pad(&mut self, multiple: usize) {
        self.0.resize(self.0.len().next_multiple_of(multiple), 0);
    }
}

/// Du 1er janvier 1601, origine des dates de Windows, à celle d'Unix.
const TO_UNIX: Duration = Duration::from_secs(11_644_473_600);
const TICKS_PER_SECOND: u64 = 10_000_000;

pub fn to_filetime(time: SystemTime) -> u64 {
    let since = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => TO_UNIX + after,
        Err(before) => TO_UNIX.saturating_sub(before.duration()),
    };
    (since.as_nanos() / 100) as u64
}

/// `None` si la date ne change pas : zéro, ou un nombre négatif.
pub fn from_filetime(ticks: u64) -> Option<SystemTime> {
    if ticks == 0 || ticks > i64::MAX as u64 {
        return None;
    }
    let nanos = (ticks % TICKS_PER_SECOND) as u32 * 100;
    let since = Duration::new(ticks / TICKS_PER_SECOND, nanos);
    match since.checked_sub(TO_UNIX) {
        Some(after) => SystemTime::UNIX_EPOCH.checked_add(after),
        None => SystemTime::UNIX_EPOCH.checked_sub(TO_UNIX - since),
    }
}
