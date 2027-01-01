//! Clés et disques USB du PC, prêtés à une VM.
//!
//! Windows réserve les secteurs d'un disque aux administrateurs. Une copie du
//! programme, lancée avec leurs droits après l'accord de l'utilisateur, ouvre donc le
//! disque choisi, donne cet accès au processus de la VM, puis se termine.

use std::fs::File;
use std::path::PathBuf;

use anyhow::Context;
use vmm_core::UsbDisk;

/// Numéro donné à une image de clé, qui n'est pas un disque de Windows.
const IMAGE: u32 = u32::MAX;

/// Disque USB du PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDisk {
    /// Celui que Windows lui donne.
    pub number: u32,
    pub name: String,
    /// En octets ; 0 pour un lecteur de cartes vide.
    pub size: u64,
    /// Lettres de lecteur.
    pub letters: Vec<char>,
}

/// Description d'une image de clé à brancher, qui vaut un disque prêté.
pub fn image(path: &std::path::Path) -> String {
    format!("file {}", path.display())
}

/// Disque décrit par [`image`] ou par [`lend`], avec son numéro. `released` est
/// appelé quand la VM l'a rendu.
pub(crate) fn take(
    text: &str,
    released: impl FnOnce(u32) + Send + 'static,
) -> anyhow::Result<(u32, UsbDisk)> {
    let (kind, rest) = text.split_once(' ').context("clé USB mal décrite")?;
    if kind == "file" {
        let path = PathBuf::from(rest);
        let file = File::options()
            .read(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("ouverture de {} impossible", path.display()))?;
        let size = file.metadata()?.len();
        let disk = UsbDisk {
            file,
            size: size / 512 * 512,
            sector: 512,
            read_only: false,
            name: "Image".into(),
            on_release: Box::new(move |file| {
                drop(file);
                released(IMAGE);
            }),
        };
        return Ok((IMAGE, disk));
    }
    host::take(rest, released).context("clé USB mal décrite")
}

#[cfg(windows)]
pub(crate) use host::open_for;
pub use host::{disks, lend};

#[cfg(windows)]
mod host {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_CANCELLED, HANDLE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeUsb, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW, FindNextVolumeW,
        FindVolumeClose, GetLogicalDrives,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{
        DISK_GEOMETRY_EX, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME,
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_IS_WRITABLE, IOCTL_DISK_UPDATE_PROPERTIES,
        IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
        StorageDeviceProperty,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, INFINITE, OpenProcess, PROCESS_DUP_HANDLE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    use super::{HostDisk, UsbDisk};

    /// Windows numérote ses disques à partir de zéro ; au-delà, on arrête de chercher.
    const MAX_DISKS: u32 = 64;
    /// Un programme ou l'explorateur peut tenir la clé un court instant.
    const LOCK_TRIES: u32 = 15;
    const LOCK_INTERVAL: Duration = Duration::from_millis(200);

    fn open(path: &str, access: u32) -> io::Result<File> {
        File::options()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
    }

    /// Envoie une demande à un pilote, et renvoie la longueur de sa réponse.
    fn control(file: &File, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
        let mut len = 0;
        // SAFETY: les deux tampons ont les longueurs annoncées et vivent pendant
        // l'appel, qui est synchrone.
        let done = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                code,
                input.as_ptr().cast::<c_void>(),
                input.len() as u32,
                output.as_mut_ptr().cast::<c_void>(),
                output.len() as u32,
                &mut len,
                std::ptr::null_mut(),
            )
        };
        match done {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(len as usize),
        }
    }

    /// Lit une structure faite seulement de nombres.
    fn ask<T: Default>(file: &File, code: u32) -> io::Result<T> {
        let mut bytes = vec![0; size_of::<T>() + 512];
        let len = control(file, code, &[], &mut bytes)?;
        if len < size_of::<T>() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: le pilote a rempli au moins la taille de `T`, une structure de
        // Windows pour laquelle toute suite d'octets est valable.
        Ok(unsafe { bytes.as_ptr().cast::<T>().read_unaligned() })
    }

    fn disk_path(number: u32) -> String {
        format!(r"\\.\PhysicalDrive{number}")
    }

    /// Nom d'un disque, s'il est relié par USB.
    fn usb_name(disk: &File) -> Option<String> {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        // SAFETY: la structure vit pendant l'appel ; seuls ses octets sont lus.
        let query = unsafe {
            std::slice::from_raw_parts((&raw const query).cast::<u8>(), size_of_val(&query))
        };
        let mut bytes = [0; 1024];
        let len = control(disk, IOCTL_STORAGE_QUERY_PROPERTY, query, &mut bytes).ok()?;
        if len < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
            return None;
        }
        // SAFETY: le tampon, plus grand que la structure, vient du pilote ; elle
        // n'est faite que de nombres.
        let descriptor = unsafe {
            bytes
                .as_ptr()
                .cast::<STORAGE_DEVICE_DESCRIPTOR>()
                .read_unaligned()
        };
        if descriptor.BusType != BusTypeUsb {
            return None;
        }
        let text = |at: u32| {
            let rest = bytes.get(at as usize..).filter(|_| at != 0)?;
            let end = rest.iter().position(|&byte| byte == 0)?;
            let text = String::from_utf8_lossy(&rest[..end]);
            Some(text.trim().to_owned()).filter(|text| !text.is_empty())
        };
        let parts = [descriptor.VendorIdOffset, descriptor.ProductIdOffset];
        let name = parts.into_iter().filter_map(text).collect::<Vec<_>>();
        Some(match name.is_empty() {
            true => "Disque USB".into(),
            false => name.join(" "),
        })
    }

    fn geometry(disk: &File) -> io::Result<(u64, u32)> {
        let geometry: DISK_GEOMETRY_EX = ask(disk, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX)?;
        Ok((geometry.DiskSize as u64, geometry.Geometry.BytesPerSector))
    }

    /// Disque qui contient ce volume, désigné sans barre finale.
    fn disk_of(volume: &str) -> Option<u32> {
        let volume = open(volume, 0).ok()?;
        let place: STORAGE_DEVICE_NUMBER = ask(&volume, IOCTL_STORAGE_GET_DEVICE_NUMBER).ok()?;
        const FILE_DEVICE_DISK: u32 = 7;
        (place.DeviceType == FILE_DEVICE_DISK).then_some(place.DeviceNumber)
    }

    /// Lettres de lecteur, avec le disque de chacune.
    fn letters() -> Vec<(char, u32)> {
        // SAFETY: cette fonction ne demande rien.
        let present = unsafe { GetLogicalDrives() };
        let letters = ('A'..='Z')
            .zip(0..)
            .filter(|(_, bit)| present >> bit & 1 != 0);
        letters
            .filter_map(|(letter, _)| Some((letter, disk_of(&format!(r"\\.\{letter}:"))?)))
            .collect()
    }

    /// Disques USB branchés au PC.
    pub fn disks() -> Vec<HostDisk> {
        let found: Vec<_> = (0..MAX_DISKS)
            .filter_map(|number| {
                let disk = open(&disk_path(number), 0).ok()?;
                let name = usb_name(&disk)?;
                let size = geometry(&disk).map_or(0, |(size, _)| size);
                Some((number, name, size))
            })
            .collect();
        if found.is_empty() {
            return Vec::new();
        }
        let letters = letters();
        found
            .into_iter()
            .map(|(number, name, size)| HostDisk {
                number,
                name,
                size,
                letters: letters
                    .iter()
                    .filter(|(_, disk)| *disk == number)
                    .map(|(letter, _)| *letter)
                    .collect(),
            })
            .collect()
    }

    /// Volumes de ce disque, même sans lettre.
    fn volumes(number: u32) -> Vec<String> {
        let mut name = [0; 64];
        let mut found = Vec::new();
        // SAFETY: `name` a la longueur annoncée, et la recherche est refermée après
        // son dernier emploi.
        unsafe {
            let search = FindFirstVolumeW(name.as_mut_ptr(), name.len() as u32);
            if search as isize == -1 {
                return found;
            }
            loop {
                let end = name.iter().position(|&unit| unit == 0).unwrap_or(0);
                let path = String::from_utf16_lossy(&name[..end]);
                let path = path.trim_end_matches('\\').to_owned();
                if disk_of(&path) == Some(number) {
                    found.push(path);
                }
                if FindNextVolumeW(search, name.as_mut_ptr(), name.len() as u32) == 0 {
                    break;
                }
            }
            FindVolumeClose(search);
        }
        found
    }

    const READ_WRITE: u32 = 0xC000_0000;

    /// Retire à Windows l'usage d'un volume, tant que le fichier renvoyé est ouvert.
    fn lock(volume: &str) -> Result<File, String> {
        let file = open(volume, READ_WRITE).map_err(|e| format!("volume inaccessible : {e}"))?;
        let mut tries = 0;
        while control(&file, FSCTL_LOCK_VOLUME, &[], &mut []).is_err() {
            tries += 1;
            if tries == LOCK_TRIES {
                return Err(
                    "un programme de ce PC s'en sert encore : fermez ses fichiers et ses \
                     fenêtres, puis réessayez"
                        .into(),
                );
            }
            std::thread::sleep(LOCK_INTERVAL);
        }
        control(&file, FSCTL_DISMOUNT_VOLUME, &[], &mut [])
            .map_err(|e| format!("Windows ne libère pas le volume : {e}"))?;
        Ok(file)
    }

    fn process(id: u32) -> io::Result<OwnedHandle> {
        // SAFETY: un identifiant invalide donne une erreur, et le résultat n'a pas
        // d'autre propriétaire.
        unsafe {
            let process = OpenProcess(PROCESS_DUP_HANDLE, 0, id);
            match process.is_null() {
                true => Err(io::Error::last_os_error()),
                false => Ok(OwnedHandle::from_raw_handle(process)),
            }
        }
    }

    fn duplicate(from: HANDLE, handle: HANDLE, to: HANDLE) -> io::Result<HANDLE> {
        let mut copy: HANDLE = std::ptr::null_mut();
        // SAFETY: Windows vérifie les trois premiers ; `copy` est à nous.
        let done =
            unsafe { DuplicateHandle(from, handle, to, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS) };
        match done {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(copy),
        }
    }

    /// Ouvre un disque pour le processus `target`, et décrit ce qu'il a reçu.
    fn open_disk(number: u32, target: u32) -> Result<String, String> {
        let text = |error: io::Error| error.to_string();
        let path = disk_path(number);
        let probe = open(&path, 0).map_err(|_| "elle n'est plus branchée au PC")?;
        // Ne jamais céder un disque interne, quoi qu'on nous demande.
        let name = usb_name(&probe).ok_or("ce n'est pas un disque USB")?;
        let (size, sector) = geometry(&probe).map_err(|_| "aucune carte n'y est insérée")?;
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        if disk_of(&format!(r"\\.\{system}")) == Some(number) {
            return Err("Windows a démarré depuis ce disque".into());
        }
        let volumes = volumes(number);
        let locks: Vec<_> = volumes
            .iter()
            .map(|volume| lock(volume))
            .collect::<Result<_, _>>()?;
        let disk = open(&path, READ_WRITE).map_err(text)?;
        const ERROR_WRITE_PROTECT: i32 = 19;
        let writable = control(&disk, IOCTL_DISK_IS_WRITABLE, &[], &mut []);
        let read_only =
            writable.is_err_and(|error| error.raw_os_error() == Some(ERROR_WRITE_PROTECT));
        let target = process(target).map_err(|_| "la VM s'est arrêtée")?;
        // SAFETY: cette fonction ne demande rien.
        let own = unsafe { GetCurrentProcess() };
        let mut handles = Vec::new();
        for file in std::iter::once(&disk).chain(&locks) {
            let copy = duplicate(own, file.as_raw_handle(), target.as_raw_handle());
            handles.push((copy.map_err(text)? as usize).to_string());
        }
        let (read_only, handles) = (u8::from(read_only), handles.join(","));
        Ok(format!(
            "disk {number} {size} {sector} {read_only} {handles} {name}"
        ))
    }

    /// Travail de la copie lancée avec les droits d'un administrateur. Sa réponse va
    /// dans le tube `pipe` du processus `asker`.
    pub fn open_for(number: u32, target: u32, asker: u32, pipe: usize) -> io::Result<()> {
        let asker = process(asker)?;
        // SAFETY: cette fonction ne demande rien.
        let own = unsafe { GetCurrentProcess() };
        let pipe = duplicate(asker.as_raw_handle(), pipe as HANDLE, own)?;
        // SAFETY: cette copie vient d'être faite pour nous seuls.
        let mut pipe = unsafe { File::from_raw_handle(pipe) };
        let answer = open_disk(number, target).unwrap_or_else(|reason| format!("error {reason}"));
        pipe.write_all(answer.as_bytes())
    }

    /// Prête un disque au processus `target`, après l'accord demandé par Windows.
    /// Renvoie de quoi le brancher, ou `None` si l'utilisateur refuse.
    pub fn lend(number: u32, target: u32) -> Result<Option<String>, String> {
        let text = |error: io::Error| error.to_string();
        let (mut answer, pipe) = io::pipe().map_err(text)?;
        let number_of_pipe = pipe.as_raw_handle() as usize;
        let own = std::process::id();
        let arguments = format!(
            "usb-open --disk {number} --target {target} --asker {own} --pipe {number_of_pipe}"
        );
        let wide = |text: &std::ffi::OsStr| text.encode_wide().chain([0]).collect::<Vec<_>>();
        let program = std::env::current_exe().map_err(text)?;
        let (program, arguments) = (wide(program.as_os_str()), wide(arguments.as_ref()));
        let verb = wide("runas".as_ref());
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: program.as_ptr(),
            lpParameters: arguments.as_ptr(),
            ..Default::default()
        };
        // SAFETY: les textes finissent par un zéro et vivent pendant l'appel.
        let started = unsafe { ShellExecuteExW(&mut info) } != 0;
        let error = io::Error::last_os_error();
        if started && !info.hProcess.is_null() {
            // SAFETY: ce processus nous est confié ; il finit toujours vite.
            unsafe {
                let process = OwnedHandle::from_raw_handle(info.hProcess);
                WaitForSingleObject(process.as_raw_handle(), INFINITE);
            }
        }
        // Sans notre bout, la lecture finit avec la réponse.
        drop(pipe);
        if !started {
            return match error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
                true => Ok(None),
                false => Err(format!("l'autorisation de Windows a échoué : {error}")),
            };
        }
        let mut reply = String::new();
        answer.read_to_string(&mut reply).map_err(text)?;
        match reply.strip_prefix("error ") {
            Some(reason) => Err(reason.into()),
            None if reply.is_empty() => Err("Windows n'a pas donné accès à la clé".into()),
            None => Ok(Some(reply)),
        }
    }

    /// Disque reçu par ce processus, décrit par la réponse de [`lend`].
    pub(super) fn take(
        text: &str,
        released: impl FnOnce(u32) + Send + 'static,
    ) -> Option<(u32, UsbDisk)> {
        let mut words = text.splitn(6, ' ');
        let number = words.next()?.parse().ok()?;
        let size = words.next()?.parse().ok()?;
        let sector = words.next()?.parse().ok()?;
        let read_only = words.next()? == "1";
        let handles: Vec<usize> = words
            .next()?
            .split(',')
            .map(|handle| handle.parse().ok())
            .collect::<Option<_>>()?;
        let mut files = handles.into_iter().map(|handle| {
            // SAFETY: la copie de ce programme qui a ouvert le disque a créé ces
            // accès pour ce processus seul, et n'en a parlé qu'une fois.
            unsafe { File::from_raw_handle(handle as RawHandle) }
        });
        let file = files.next()?;
        let locks: Vec<File> = files.collect();
        let disk = UsbDisk {
            file,
            size,
            sector,
            read_only,
            name: words.next()?.into(),
            on_release: Box::new(move |file| {
                // La VM a pu changer les partitions : Windows les relit.
                let _ = control(&file, IOCTL_DISK_UPDATE_PROPERTIES, &[], &mut []);
                drop((file, locks));
                released(number);
            }),
        };
        Some((number, disk))
    }

    #[cfg(test)]
    mod tests {
        use std::os::windows::io::IntoRawHandle;

        use super::*;

        #[test]
        fn internal_disks_are_never_offered() {
            let system = disk_of(r"\\.\C:").expect("le disque de Windows");
            let disk = open(&disk_path(system), 0).unwrap();
            assert_eq!(usb_name(&disk), None);
            assert!(disks().iter().all(|disk| disk.number != system));
            assert!(geometry(&disk).unwrap().0 > 1 << 30);
            let reason = open_disk(system, std::process::id()).unwrap_err();
            assert_eq!(reason, "ce n'est pas un disque USB");
            assert!(volumes(system).len() > 1);

            // Le même refus, par le chemin que suit la copie lancée à part.
            let (mut answer, pipe) = io::pipe().unwrap();
            let own = std::process::id();
            open_for(system, own, own, pipe.as_raw_handle() as usize).unwrap();
            drop(pipe);
            let mut reply = String::new();
            answer.read_to_string(&mut reply).unwrap();
            assert_eq!(reply, format!("error {reason}"));
        }

        #[test]
        fn a_lent_disk_is_described_in_full() {
            let (mut read, write) = io::pipe().unwrap();
            let handle = write.into_raw_handle() as usize;
            let text = format!("2 1024 512 1 {handle} Marque Clé bleue");
            let (number, disk) = take(&text, |_| {}).unwrap();
            assert_eq!((number, disk.size, disk.sector), (2, 1024, 512));
            assert!(disk.read_only);
            assert_eq!(disk.name, "Marque Clé bleue");
            (disk.on_release)(disk.file);
            // Tout est refermé.
            assert_eq!(read.read(&mut [0]).unwrap(), 0);
            assert!(take("2 1024 512 1", |_| {}).is_none());
        }
    }
}

/// Aucun backend n'existe encore ailleurs que sous Windows.
#[cfg(not(windows))]
mod host {
    pub fn disks() -> Vec<super::HostDisk> {
        Vec::new()
    }

    pub fn lend(_: u32, _: u32) -> Result<Option<String>, String> {
        Err("seulement sous Windows".into())
    }

    pub(super) fn take(
        _: &str,
        _: impl FnOnce(u32) + Send + 'static,
    ) -> Option<(u32, super::UsbDisk)> {
        None
    }
}

/// Le disque demandé, prêté par la copie du programme lancée avec plus de droits.
#[derive(clap::Args)]
pub(crate) struct OpenArgs {
    #[arg(long)]
    disk: u32,
    /// Processus de la VM
    #[arg(long)]
    target: u32,
    /// Processus qui attend la réponse, et son tube
    #[arg(long)]
    asker: u32,
    #[arg(long)]
    pipe: usize,
}

impl OpenArgs {
    pub fn run(&self) -> anyhow::Result<()> {
        #[cfg(windows)]
        return Ok(open_for(self.disk, self.target, self.asker, self.pipe)?);
        #[cfg(not(windows))]
        anyhow::bail!("seulement sous Windows");
    }
}
