//! Mémoire morte : l'invité la lit, et ses écritures n'ont pas d'effet.

use crate::BusDevice;

pub struct Rom(pub Vec<u8>);

impl BusDevice for Rom {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        let content = self.0.get(offset as usize..).unwrap_or_default();
        let len = data.len().min(content.len());
        data[..len].copy_from_slice(&content[..len]);
    }

    fn write(&mut self, _: u64, _: &[u8]) {}
}
