//! Image disque brute (`raw`) : le fichier est la copie exacte du disque.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const SECTOR_SIZE: u64 = 512;

pub struct DiskImage {
    file: File,
    sectors: u64,
    read_only: bool,
}

impl DiskImage {
    /// Crée un disque vide, sans jamais écraser un fichier existant.
    ///
    /// Le fichier est « creux » : seules les zones écrites occupent de la place.
    pub fn create(path: &Path, size: u64) -> io::Result<()> {
        if size == 0 || !size.is_multiple_of(SECTOR_SIZE) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "la taille d'un disque doit être un multiple non nul de 512 octets",
            ));
        }
        let file = File::create_new(path)?;
        make_sparse(&file)?;
        file.set_len(size)
    }

    /// Ouvre une image. Un disque modifiable est réservé à une seule VM : deux
    /// systèmes écrivant sur le même disque le corrompraient.
    pub fn open(path: &Path, read_only: bool) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(!read_only);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            options.share_mode(if read_only { FILE_SHARE_READ } else { 0 });
        }
        let file = options.open(path)?;
        let sectors = file.metadata()?.len() / SECTOR_SIZE;
        if sectors == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "image disque vide",
            ));
        }
        Ok(Self {
            file,
            sectors,
            read_only,
        })
    }

    /// Capacité d'une image et place qu'elle occupe vraiment, en octets. Marche
    /// aussi pendant qu'une VM l'utilise.
    pub fn usage(path: &Path) -> io::Result<(u64, u64)> {
        let capacity = std::fs::metadata(path)?.len();
        Ok((capacity, allocated_size(path)?))
    }

    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn read_at(&mut self, offset: u64, data: &mut [u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(data)
    }

    pub fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(data)
    }

    /// Garantit que les écritures survivent à une coupure de courant.
    pub fn flush(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

#[cfg(windows)]
fn allocated_size(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GetLastError, NO_ERROR, SetLastError};
    use windows_sys::Win32::Storage::FileSystem::{GetCompressedFileSizeW, INVALID_FILE_SIZE};

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0;
    // SAFETY: `path` se termine par un zéro et `high` reçoit le résultat.
    let (low, error) = unsafe {
        SetLastError(NO_ERROR);
        let low = GetCompressedFileSizeW(path.as_ptr(), &mut high);
        (low, GetLastError())
    };
    // Cette valeur est aussi une taille possible : seule l'erreur tranche.
    if low == INVALID_FILE_SIZE && error != NO_ERROR {
        return Err(io::Error::from_raw_os_error(error.cast_signed()));
    }
    Ok(u64::from(high) << 32 | u64::from(low))
}

#[cfg(unix)]
fn allocated_size(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.blocks() * 512)
}

#[cfg(windows)]
fn make_sparse(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;

    let mut returned = 0;
    // SAFETY: descripteur valide ; cette commande n'exige aucun tampon.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            null(),
            0,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Ailleurs, agrandir un fichier suffit à le rendre creux.
#[cfg(not(windows))]
fn make_sparse(_: &File) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Image temporaire, supprimée à la fin du test.
    pub struct TempDisk(pub PathBuf);

    impl TempDisk {
        pub fn new(name: &str, size: u64) -> Self {
            let name = format!("vmstudio-{}-{name}.img", std::process::id());
            let path = std::env::temp_dir().join(name);
            DiskImage::create(&path, size).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDisk {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}
