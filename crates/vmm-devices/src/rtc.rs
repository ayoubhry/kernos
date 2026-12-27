//! Horloge CMOS (MC146818), en lecture seule : elle donne l'heure de l'hôte,
//! UTC pour Linux ou locale pour Windows.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::BusDevice;
use crate::state::{self, Archive, Stored};

/// Diviseur normal, et cadence habituelle des interruptions.
const STATUS_A: u8 = 0x26;
/// L'heure est sur le point de changer. Windows mesure le temps en guettant ce
/// bit, une fois par seconde.
const UPDATE_IN_PROGRESS: u8 = 0x80;
const UPDATE_LEN: Duration = Duration::from_millis(2);
/// Mode 24 heures (bit 1), valeurs en BCD : Linux ignore le mode binaire.
const STATUS_B: u8 = 0b010;
/// Pile et mémoire valides.
const STATUS_D: u8 = 0x80;

#[derive(Default)]
pub struct Rtc {
    index: u8,
    local_time: bool,
}

impl Rtc {
    pub const BASE: u16 = 0x70;
    pub const LEN: u64 = 2;

    /// Horloge à l'heure locale de l'hôte, comme Windows la suppose.
    pub fn local_time() -> Self {
        Self {
            local_time: true,
            ..Self::default()
        }
    }

    fn register(&self, now: Duration) -> u8 {
        let unix_seconds = now.as_secs();
        let time = unix_seconds % 86_400;
        let days = unix_seconds / 86_400;
        let (year, month, day) = civil_date(days);
        let value = match self.index {
            0x0A => {
                let left = Duration::from_secs(1) - Duration::from_nanos(now.subsec_nanos().into());
                return if left <= UPDATE_LEN {
                    STATUS_A | UPDATE_IN_PROGRESS
                } else {
                    STATUS_A
                };
            }
            0x0B => return STATUS_B,
            0x0D => return STATUS_D,
            0x00 => time % 60,
            0x02 => time / 60 % 60,
            0x04 => time / 3600,
            // Dimanche vaut 1 ; le 1er janvier 1970 était un jeudi.
            0x06 => (days + 4) % 7 + 1,
            0x07 => day,
            0x08 => month,
            0x09 => year % 100,
            0x32 => year / 100,
            _ => 0,
        };
        (value / 10 * 16 + value % 10) as u8
    }
}

/// Minutes à ajouter à l'heure UTC pour obtenir celle de l'hôte.
#[cfg(windows)]
fn utc_offset() -> i64 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: `zone` est valide et modifiable pendant l'appel.
    let period = unsafe { GetTimeZoneInformation(&mut zone) };
    let season = match period {
        TIME_ZONE_ID_STANDARD => zone.StandardBias,
        TIME_ZONE_ID_DAYLIGHT => zone.DaylightBias,
        _ => 0,
    };
    -i64::from(zone.Bias + season)
}

#[cfg(not(windows))]
fn utc_offset() -> i64 {
    0
}

/// Date grégorienne (année, mois, jour) du énième jour après le 1er janvier 1970.
fn civil_date(days: u64) -> (u64, u64, u64) {
    // Années comptées à partir de mars : le jour bissextile tombe en dernier.
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = (shifted_month + 2) % 12 + 1;
    let year = era * 400 + year_of_era + u64::from(month <= 2);
    (year, month, day)
}

impl BusDevice for Rtc {
    fn read(&mut self, offset: u64, data: &mut [u8]) {
        data.fill(0xFF);
        if let (1, [value, ..]) = (offset, data) {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let mut now = now.unwrap_or_default();
            if self.local_time {
                let seconds = now.as_secs().saturating_add_signed(utc_offset() * 60);
                now = Duration::new(seconds, now.subsec_nanos());
            }
            *value = self.register(now);
        }
    }

    fn write(&mut self, offset: u64, data: &[u8]) {
        if let (0, [index, ..]) = (offset, data) {
            // Le bit 7 masque les NMI, il ne fait pas partie de l'index.
            self.index = index & 0x7F;
        }
    }

    fn store(&mut self, state: &mut Archive) -> state::Result {
        self.index.store(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_dates() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
        assert_eq!(civil_date(11_017), (2000, 3, 1));
        assert_eq!(civil_date(20_453), (2025, 12, 31));
        assert_eq!(civil_date(20_454), (2026, 1, 1));
    }

    #[test]
    fn exposes_time_registers() {
        // Vendredi 13 février 2009, 23:31:30 UTC.
        let expected = [
            (0x00, 0x30),
            (0x02, 0x31),
            (0x04, 0x23),
            (0x06, 6),
            (0x07, 0x13),
            (0x08, 2),
            (0x09, 9),
            (0x32, 0x20),
        ];
        for (index, value) in expected {
            let now = Duration::from_secs(1_234_567_890);
            let rtc = Rtc {
                index,
                ..Rtc::default()
            };
            assert_eq!(rtc.register(now), value);
        }
        let status = Rtc {
            index: 0x0A,
            ..Rtc::default()
        };
        assert_eq!(status.register(Duration::from_millis(997)), 0x26);
        assert_eq!(status.register(Duration::from_millis(999)), 0xA6);
    }
}
