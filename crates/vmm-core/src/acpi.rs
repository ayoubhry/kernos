//! Tables ACPI minimales, au profil « hardware-reduced » : pas de PIC, de PIT
//! ni d'autre matériel hérité à émuler.

use vmm_devices::{IoApic, PciConfigPorts, PowerControl, Rtc, SerialPort};

use crate::memory::{MMIO_HOLE_START, PCI_WINDOW_END};

pub const RSDP_ADDR: u64 = 0xE_0000;
/// IRQ historique de COM1.
pub const COM1_IRQ: u8 = 4;

const LOCAL_APIC_ADDR: u32 = 0xFEE0_0000;
const HEADER_LEN: usize = 36;

/// Construit les tables à charger d'un bloc à [`RSDP_ADDR`], pour une machine à
/// `cpus` processeurs.
pub fn build_tables(cpus: u32) -> Vec<u8> {
    let mut blob = vec![0; 64]; // place du RSDP, écrit en dernier
    let mut append = |table: Vec<u8>| {
        let addr = RSDP_ADDR + blob.len() as u64;
        blob.extend(table);
        blob.resize(blob.len().next_multiple_of(16), 0);
        addr
    };
    let dsdt = append(table(b"DSDT", 2, &dsdt_body()));
    let fadt = append(table(b"FACP", 6, &fadt_body(dsdt)));
    let madt = append(table(b"APIC", 5, &madt_body(cpus)));
    let xsdt = append(table(
        b"XSDT",
        1,
        &[fadt.to_le_bytes(), madt.to_le_bytes()].concat(),
    ));
    let rsdp = rsdp(xsdt);
    blob[..rsdp.len()].copy_from_slice(&rsdp);
    blob
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |sum, b| sum.wrapping_sub(*b))
}

fn table(signature: &[u8; 4], revision: u8, body: &[u8]) -> Vec<u8> {
    let mut t = Vec::with_capacity(HEADER_LEN + body.len());
    t.extend(signature);
    t.extend(((HEADER_LEN + body.len()) as u32).to_le_bytes());
    t.extend([revision, 0]);
    t.extend(b"VMSTUD");
    t.extend(b"VMSTUDIO");
    t.extend(1u32.to_le_bytes());
    t.extend(b"VMST");
    t.extend(1u32.to_le_bytes());
    t.extend(body);
    t[9] = checksum(&t);
    t
}

fn rsdp(xsdt: u64) -> [u8; 36] {
    let mut r = [0; 36];
    r[..8].copy_from_slice(b"RSD PTR ");
    r[9..15].copy_from_slice(b"VMSTUD");
    r[15] = 2;
    r[20..24].copy_from_slice(&36u32.to_le_bytes());
    r[24..32].copy_from_slice(&xsdt.to_le_bytes());
    r[8] = checksum(&r[..20]);
    r[32] = checksum(&r);
    r
}

fn fadt_body(dsdt: u64) -> Vec<u8> {
    const LEN: usize = 276;
    const BOOT_NO_VGA: u16 = 1 << 2;
    const WBINVD: u32 = 1 << 0;
    const NO_FIXED_POWER_BUTTON: u32 = 1 << 4;
    const NO_FIXED_SLEEP_BUTTON: u32 = 1 << 5;
    const RESET_REGISTER: u32 = 1 << 10;
    const HARDWARE_REDUCED: u32 = 1 << 20;

    let mut fadt = [0; LEN];
    // Décalages comptés depuis le début de la table, comme dans la norme.
    let mut put = |offset: usize, bytes: &[u8]| {
        fadt[offset..offset + bytes.len()].copy_from_slice(bytes);
    };
    put(109, &BOOT_NO_VGA.to_le_bytes());
    let flags =
        WBINVD | NO_FIXED_POWER_BUTTON | NO_FIXED_SLEEP_BUTTON | RESET_REGISTER | HARDWARE_REDUCED;
    put(112, &flags.to_le_bytes());
    put(116, &io_register(PowerControl::RESET));
    put(128, &[PowerControl::RESET_VALUE]);
    put(140, &dsdt.to_le_bytes());
    put(244, &io_register(PowerControl::SLEEP_CONTROL));
    put(256, &io_register(PowerControl::SLEEP_STATUS));
    fadt[HEADER_LEN..].to_vec()
}

/// « Generic Address Structure » d'un port d'E/S de 8 bits.
fn io_register(port: u16) -> [u8; 12] {
    let [low, high] = port.to_le_bytes();
    [1, 8, 0, 1, low, high, 0, 0, 0, 0, 0, 0]
}

fn madt_body(cpus: u32) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend(LOCAL_APIC_ADDR.to_le_bytes());
    m.extend(0u32.to_le_bytes()); // aucun PIC 8259
    for id in 0..cpus as u8 {
        m.extend([0, 8, id, id, 1, 0, 0, 0]); // APIC local `id`, actif
    }
    m.extend([1, 12, 0, 0]); // IOAPIC 0
    m.extend(IoApic::BASE.to_le_bytes());
    m.extend(0u32.to_le_bytes()); // première interruption globale
    m
}

/// AML équivalent à :
///
/// ```text
/// Name (_S5, Package () { 5, 5, 0, 0 })
/// Device (\_SB.COM1) {
///     Name (_HID, EisaId ("PNP0501"))
///     Name (_CRS, ResourceTemplate () {
///         IO (Decode16, 0x3F8, 0x3F8, 1, 8)
///         Interrupt (ResourceConsumer, Edge, ActiveHigh, Exclusive) { 4 }
///     })
/// }
/// Device (\_SB.RTC0) {
///     Name (_HID, EisaId ("PNP0B00"))
///     Name (_CRS, ResourceTemplate () { IO (Decode16, 0x70, 0x70, 1, 2) })
/// }
/// Device (\_SB.PCI0) {
///     Name (_HID, EisaId ("PNP0A03"))
///     Name (_CRS, ResourceTemplate () {
///         WordBusNumber (..., 0, 0, ...)
///         IO (Decode16, 0xCF8, 0xCF8, 1, 8)
///         DWordMemory (..., 0xC0000000, 0xF7FFFFFF, ...)
///     })
/// }
/// ```
fn dsdt_body() -> Vec<u8> {
    const S5: u8 = PowerControl::S5_SLEEP_TYPE;
    let s5 = [
        b"\x08_S5_\x12".as_slice(),
        &with_package_length(&[4, 0x0A, S5, 0x0A, S5, 0, 0]),
    ]
    .concat();

    let interrupt = [0x89, 6, 0, 0b0011, 1, COM1_IRQ, 0, 0, 0];
    let com1 = device(
        b"COM1",
        [0x05, 0x01],
        &[
            &io_ports(SerialPort::COM1, SerialPort::LEN),
            interrupt.as_slice(),
        ]
        .concat(),
    );

    // Sans interruption : Linux lit l'heure, mais n'y règle pas d'alarme.
    let rtc = device(b"RTC0", [0x0B, 0x00], &io_ports(Rtc::BASE, Rtc::LEN));

    // Bus 0 à 0, sur 1 : évite à l'invité de sonder 255 bus vides.
    let bus_numbers = [0x88, 13, 0, 2, 0x0C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];
    let start = MMIO_HOLE_START as u32;
    let end = PCI_WINDOW_END as u32;
    let mut memory = vec![0x87, 23, 0, 0, 0x0C, 1];
    for value in [0, start, end - 1, 0, end - start] {
        memory.extend(value.to_le_bytes());
    }
    let pci = device(
        b"PCI0",
        [0x0A, 0x03],
        &[
            bus_numbers.as_slice(),
            &io_ports(PciConfigPorts::BASE, PciConfigPorts::LEN),
            &memory,
        ]
        .concat(),
    );
    let scope = [b"\\_SB_".as_slice(), &com1, &rtc, &pci].concat();
    [s5, vec![0x10], with_package_length(&scope)].concat()
}

fn io_ports(base: u16, len: u64) -> [u8; 8] {
    let [low, high] = base.to_le_bytes();
    [0x47, 1, low, high, low, high, 1, len as u8]
}

/// Objet `Device` avec un identifiant « PNPxxyy » et ses ressources.
fn device(name: &[u8; 4], pnp_id: [u8; 2], resources: &[u8]) -> Vec<u8> {
    const END_TAG: [u8; 2] = [0x79, 0];
    let len = (resources.len() + END_TAG.len()) as u8;
    let buffer = [&[0x0A, len], resources, &END_TAG].concat();
    let body = [
        name.as_slice(),
        b"\x08_HID\x0C\x41\xD0",
        &pnp_id,
        b"\x08_CRS\x11",
        &with_package_length(&buffer),
    ]
    .concat();
    [b"\x5B\x82".as_slice(), &with_package_length(&body)].concat()
}

/// Préfixe `body` par son `PkgLength`, qui compte aussi ses propres octets.
fn with_package_length(body: &[u8]) -> Vec<u8> {
    let short = body.len() + 1;
    let prefix = if short < 64 {
        vec![short as u8]
    } else {
        let long = body.len() + 2;
        assert!(long < 1 << 12, "bloc AML trop long");
        vec![0x40 | (long & 0xF) as u8, (long >> 4) as u8]
    };
    [prefix.as_slice(), body].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(bytes: &[u8]) -> u8 {
        bytes.iter().fold(0, |sum, b| sum.wrapping_add(*b))
    }

    fn table_at(blob: &[u8], pointer: &[u8]) -> Vec<u8> {
        let addr = u64::from_le_bytes(pointer.try_into().unwrap());
        let start = (addr - RSDP_ADDR) as usize;
        let len = u32::from_le_bytes(blob[start + 4..start + 8].try_into().unwrap());
        blob[start..start + len as usize].to_vec()
    }

    #[test]
    fn tables_are_linked_and_checksummed() {
        let blob = build_tables(3);
        assert_eq!(sum(&blob[..20]), 0);
        assert_eq!(sum(&blob[..36]), 0);

        let xsdt = table_at(&blob, &blob[24..32]);
        let fadt = table_at(&blob, &xsdt[36..44]);
        let madt = table_at(&blob, &xsdt[44..52]);
        let dsdt = table_at(&blob, &fadt[140..148]);
        for (table, signature) in [
            (&xsdt, b"XSDT"),
            (&fadt, b"FACP"),
            (&madt, b"APIC"),
            (&dsdt, b"DSDT"),
        ] {
            assert_eq!(&table[..4], signature);
            assert_eq!(sum(table), 0);
        }
        assert_eq!(fadt.len(), 276);
        let cpus = madt[44..].chunks(8).take_while(|entry| entry[0] == 0);
        assert_eq!(cpus.map(|entry| entry[3]).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn package_length_uses_one_or_two_bytes() {
        assert_eq!(with_package_length(&[0; 62])[0], 63);
        // 63 octets et 2 de préfixe : 65 = 0x41.
        assert_eq!(with_package_length(&[0; 63])[..2], [0x41, 0x04]);
    }
}
