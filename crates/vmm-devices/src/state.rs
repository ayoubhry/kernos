//! État d'une machine mise en pause, sous forme d'octets.
//!
//! Le même code sert dans les deux sens : [`Stored::store`] parcourt les champs, et
//! [`Archive`] les écrit ou les remplace. Les deux ne peuvent donc pas diverger.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::hash::Hash;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(&'static str);

impl Error {
    pub const MISMATCH: Self =
        Self("elle ne correspond plus à cette VM, ou vient d'une autre version de Kernos");
    pub const DISK: Self = Self("le disque de la VM ne s'enregistre pas");
    pub const CHANGED_DISK: Self = Self("le disque de la VM a changé pendant sa pause");
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T = ()> = std::result::Result<T, Error>;

pub enum Archive {
    Saving(Vec<u8>),
    /// Octets, et position du prochain.
    Loading(Vec<u8>, usize),
}

impl Archive {
    pub fn saving() -> Self {
        Self::Saving(Vec::new())
    }

    pub fn loading(bytes: Vec<u8>) -> Self {
        Self::Loading(bytes, 0)
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading(..))
    }

    /// Octets enregistrés, ou qui restent à lire.
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Self::Saving(bytes) => bytes,
            Self::Loading(bytes, at) => bytes[at..].to_vec(),
        }
    }

    pub fn is_finished(&self) -> bool {
        match self {
            Self::Saving(_) => true,
            Self::Loading(bytes, at) => *at == bytes.len(),
        }
    }

    pub fn bytes(&mut self, target: &mut [u8]) -> Result {
        match self {
            Self::Saving(bytes) => bytes.extend(&*target),
            Self::Loading(bytes, at) => {
                let end = at.checked_add(target.len()).ok_or(Error::MISMATCH)?;
                target.copy_from_slice(bytes.get(*at..end).ok_or(Error::MISMATCH)?);
                *at = end;
            }
        }
        Ok(())
    }

    /// Valeur qui ne se restaure pas, mais doit être la même des deux côtés.
    pub fn same<T: Stored + PartialEq + Clone>(&mut self, value: &T) -> Result {
        let mut stored = value.clone();
        stored.store(self)?;
        if stored == *value {
            Ok(())
        } else {
            Err(Error::MISMATCH)
        }
    }

    /// Nombre d'éléments d'une liste.
    fn len(&mut self, len: usize) -> Result<usize> {
        let mut stored = len;
        stored.store(self)?;
        match self {
            // Chaque élément prend au moins un octet : un nombre absurde ne doit pas
            // réserver toute la mémoire de l'hôte.
            Self::Loading(bytes, at) if stored > bytes.len() - *at => Err(Error::MISMATCH),
            _ => Ok(stored),
        }
    }
}

/// Se retrouve à l'identique après une pause.
pub trait Stored {
    fn store(&mut self, state: &mut Archive) -> Result;
}

macro_rules! numbers {
    ($($number:ty)*) => {$(
        impl Stored for $number {
            fn store(&mut self, state: &mut Archive) -> Result {
                let mut bytes = self.to_le_bytes();
                state.bytes(&mut bytes)?;
                *self = Self::from_le_bytes(bytes);
                Ok(())
            }
        }
    )*};
}
numbers!(u8 u16 u32 u64 u128 i32 f64);

impl Stored for usize {
    fn store(&mut self, state: &mut Archive) -> Result {
        let mut number = *self as u64;
        number.store(state)?;
        *self = number.try_into().map_err(|_| Error::MISMATCH)?;
        Ok(())
    }
}

impl Stored for bool {
    fn store(&mut self, state: &mut Archive) -> Result {
        let mut byte = u8::from(*self);
        byte.store(state)?;
        *self = byte != 0;
        Ok(())
    }
}

impl Stored for String {
    fn store(&mut self, state: &mut Archive) -> Result {
        let mut bytes = std::mem::take(self).into_bytes();
        bytes.store(state)?;
        *self = Self::from_utf8(bytes).map_err(|_| Error::MISMATCH)?;
        Ok(())
    }
}

/// De longueur fixe : elle n'est pas enregistrée.
impl<T: Stored> Stored for [T] {
    fn store(&mut self, state: &mut Archive) -> Result {
        self.iter_mut().try_for_each(|item| item.store(state))
    }
}

impl<T: Stored, const N: usize> Stored for [T; N] {
    fn store(&mut self, state: &mut Archive) -> Result {
        self.as_mut_slice().store(state)
    }
}

impl<T: Stored + Default> Stored for Vec<T> {
    fn store(&mut self, state: &mut Archive) -> Result {
        let len = state.len(self.len())?;
        self.resize_with(len, T::default);
        self.iter_mut().try_for_each(|item| item.store(state))
    }
}

impl<T: Stored + Default> Stored for VecDeque<T> {
    fn store(&mut self, state: &mut Archive) -> Result {
        let len = state.len(self.len())?;
        self.resize_with(len, T::default);
        self.iter_mut().try_for_each(|item| item.store(state))
    }
}

impl<T: Stored + Default> Stored for Option<T> {
    fn store(&mut self, state: &mut Archive) -> Result {
        let mut is_some = self.is_some();
        is_some.store(state)?;
        if is_some {
            self.get_or_insert_with(T::default).store(state)
        } else {
            *self = None;
            Ok(())
        }
    }
}

impl<K, V> Stored for HashMap<K, V>
where
    K: Stored + Default + Eq + Hash,
    V: Stored + Default,
{
    fn store(&mut self, state: &mut Archive) -> Result {
        let mut entries: Vec<(K, V)> = std::mem::take(self).into_iter().collect();
        entries.store(state)?;
        self.extend(entries);
        Ok(())
    }
}

impl<A: Stored, B: Stored> Stored for (A, B) {
    fn store(&mut self, state: &mut Archive) -> Result {
        self.0.store(state)?;
        self.1.store(state)
    }
}

/// Décrit une structure par ses champs. Ceux qui manquent à la liste gardent leur
/// valeur : ils viennent de la configuration, pas de l'invité.
macro_rules! stored {
    ($name:ident { $($field:tt),* $(,)? }) => {
        impl $crate::state::Stored for $name {
            fn store(&mut self, state: &mut $crate::state::Archive) -> $crate::state::Result {
                $($crate::state::Stored::store(&mut self.$field, state)?;)*
                Ok(())
            }
        }
    };
}
pub(crate) use stored;

/// Temps écoulé pour l'invité : il s'arrête pendant une pause.
pub struct Clock {
    start: Instant,
    /// Durée écoulée avant `start`.
    before: Duration,
}

impl Clock {
    pub fn elapsed(&self) -> Duration {
        self.before + self.start.elapsed()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            before: Duration::ZERO,
        }
    }
}

impl Stored for Clock {
    fn store(&mut self, state: &mut Archive) -> Result {
        let mut nanos = self.elapsed().as_nanos() as u64;
        nanos.store(state)?;
        self.before = Duration::from_nanos(nanos);
        self.start = Instant::now();
        Ok(())
    }
}

/// Confie l'état au thread d'un appareil, seul à connaître la suite.
pub struct Handover {
    state: Archive,
    back: Sender<(Archive, Result)>,
}

impl Handover {
    /// Fait passer `state` par un autre thread et attend son retour. `send` renvoie
    /// faux si ce thread a disparu.
    pub fn through(state: &mut Archive, send: impl FnOnce(Self) -> bool) -> Result {
        let (back, returned) = channel();
        let handover = Self {
            state: std::mem::replace(state, Archive::saving()),
            back,
        };
        if !send(handover) {
            return Err(Error::MISMATCH);
        }
        let result;
        (*state, result) = returned.recv().map_err(|_| Error::MISMATCH)?;
        result
    }

    /// Côté du thread. Renvoie vrai s'il doit ensuite s'arrêter : une fois l'état
    /// enregistré, plus rien ne doit toucher à la mémoire de l'invité.
    pub fn complete(mut self, store: impl FnOnce(&mut Archive) -> Result) -> bool {
        let result = store(&mut self.state);
        let is_over = !self.state.is_loading();
        let _ = self.back.send((self.state, result));
        is_over
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Copie un état dans un autre, comme une pause suivie d'une reprise.
    pub fn transfer<A: Stored + ?Sized, B: Stored + ?Sized>(from: &mut A, to: &mut B) {
        let mut state = Archive::saving();
        from.store(&mut state).unwrap();
        let mut state = Archive::loading(state.into_bytes());
        to.store(&mut state).unwrap();
        assert!(state.is_finished());
    }

    #[derive(Debug, Default, Clone, PartialEq)]
    struct Sample {
        number: u16,
        text: String,
        list: Vec<Option<u32>>,
        queue: VecDeque<(bool, f64)>,
        array: [u8; 3],
    }
    stored!(Sample {
        number,
        text,
        list,
        queue,
        array
    });

    #[test]
    fn values_survive_the_trip() {
        let mut from = Sample {
            number: 0xBEEF,
            text: "é".into(),
            list: vec![None, Some(7)],
            queue: [(true, -0.5)].into(),
            array: [1, 2, 3],
        };
        let expected = from.clone();
        let mut to = Sample {
            list: vec![Some(1); 5],
            ..Sample::default()
        };
        transfer(&mut from, &mut to);
        assert_eq!((from, to), (expected.clone(), expected));
    }

    #[test]
    fn damaged_content_is_refused() {
        let mut state = Archive::saving();
        vec![1u32, 2].store(&mut state).unwrap();
        let bytes = state.into_bytes();
        for len in 0..bytes.len() {
            let mut state = Archive::loading(bytes[..len].to_vec());
            assert_eq!(Vec::<u32>::new().store(&mut state), Err(Error::MISMATCH));
        }
        let mut state = Archive::loading(vec![0xFF; 16]);
        assert_eq!(Vec::<u8>::new().store(&mut state), Err(Error::MISMATCH));
        assert_eq!(Archive::loading(vec![1]).same(&2u8), Err(Error::MISMATCH));
    }

    #[test]
    fn clocks_do_not_run_during_a_pause() {
        let mut clock = Clock::default();
        transfer(&mut 3_000_000_000u64, &mut clock);
        let elapsed = clock.elapsed().as_secs_f64();
        assert!((3.0..4.0).contains(&elapsed));
    }
}
