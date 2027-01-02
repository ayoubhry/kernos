//! Images disque. Une image brute (`raw`) est la copie exacte du disque ; une
//! [couche](layer) ne contient que ce qui a changé depuis un instantané.

mod layer;
mod qcow2;

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Traffic;
use crate::state::{self, Archive, Stored};
use layer::{Footer, Layer, Map};
use qcow2::Qcow2;

pub const SECTOR_SIZE: u64 = 512;
/// Limite de couches empilées ; arrête aussi une couche qui se désigne elle-même.
const MAX_LAYERS: usize = 256;

pub struct DiskImage {
    content: Content,
    size: u64,
    read_only: bool,
    layer: Option<Layer>,
    traffic: Arc<Traffic>,
}

/// Où se trouvent les octets de l'image.
enum Content {
    File(File),
    Memory(Vec<u8>),
    /// Morceau d'un disque, à partir de `start`.
    Part {
        whole: Arc<Mutex<DiskImage>>,
        start: u64,
    },
}

impl DiskImage {
    /// Image en lecture seule fabriquée par le programme, d'une taille multiple de
    /// celle d'un secteur.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let size = bytes.len() as u64;
        debug_assert!(size > 0 && size.is_multiple_of(SECTOR_SIZE));
        Self {
            content: Content::Memory(bytes),
            size,
            read_only: true,
            layer: None,
            traffic: Arc::default(),
        }
    }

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

    /// Fait d'une image qcow2 ou brute un nouveau disque, sans écraser un fichier existant.
    pub fn convert(source: &Path, path: &Path) -> io::Result<()> {
        let mut file = open_file(source, false)?;
        let image = Qcow2::open(file.try_clone()?)?;
        let size = match &image {
            Some(image) => image.size,
            None => file.metadata()?.len(),
        };
        Self::create(path, size)?;
        let result = open_file(path, true).and_then(|mut target| {
            match image {
                Some(image) => qcow2::write_all(image, &mut target)?,
                None => copy_sparse(&mut file, &mut target)?,
            }
            target.sync_all()
        });
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    /// Fait plusieurs disques d'un seul, un par morceau : Android garde ses données sur
    /// un second disque, mais une VM n'a ainsi qu'un fichier.
    pub fn split(self, parts: &[Range<u64>]) -> io::Result<Vec<Self>> {
        let is_valid = |part: &Range<u64>| {
            let edges = [part.start, part.end];
            part.start < part.end
                && part.end <= self.size
                && edges.iter().all(|edge| edge.is_multiple_of(SECTOR_SIZE))
        };
        if !parts.iter().all(is_valid) {
            return Err(invalid("le disque ne peut pas être coupé à cet endroit"));
        }
        let read_only = self.read_only;
        let whole = Arc::new(Mutex::new(self));
        let part = |part: &Range<u64>| Self {
            content: Content::Part {
                whole: whole.clone(),
                start: part.start,
            },
            size: part.end - part.start,
            read_only,
            layer: None,
            traffic: Arc::default(),
        };
        Ok(parts.iter().map(part).collect())
    }

    /// Copie une image brute dans un disque brut, à partir de `start`. Cette place doit
    /// être vide : les zones nulles ne sont pas écrites.
    pub fn insert(path: &Path, start: u64, image: &Path) -> io::Result<()> {
        let mut source = open_file(image, false)?;
        let mut target = open_file(path, true)?;
        let end = start.checked_add(source.metadata()?.len());
        if end.is_none_or(|end| end > target.metadata().map_or(0, |target| target.len())) {
            return Err(invalid("l'image ne tient pas dans le disque"));
        }
        target.seek(SeekFrom::Start(start))?;
        copy_sparse(&mut source, &mut target)?;
        target.sync_all()
    }
    /// Agrandit un disque brut, sans occuper plus de place.
    pub fn grow(path: &Path, size: u64) -> io::Result<()> {
        let file = open_file(path, true)?;
        if size < file.metadata()?.len() || !size.is_multiple_of(SECTOR_SIZE) {
            return Err(invalid("taille de disque impossible"));
        }
        file.set_len(size)
    }

    /// Crée une couche vide au-dessus de `parent`, dans le même dossier. Le
    /// parent ne doit ensuite plus être modifié. Même contenu, donc même date : une
    /// VM en pause reconnaît son disque.
    pub fn create_layer(path: &Path, parent: &Path) -> io::Result<()> {
        let name = parent.file_name().and_then(|name| name.to_str());
        let footer = Footer {
            // Un niveau de moins que permis : la couche s'y ajoute.
            capacity: Self::open_layers(parent, false, 1)?.size,
            parent: name.unwrap_or_default().to_owned(),
        };
        let date = std::fs::metadata(parent)?.modified()?;
        let mut file = File::create_new(path)?;
        let result = footer
            .write(&mut file)
            .and_then(|()| file.set_modified(date));
        drop(file);
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    /// Ouvre un disque modifiable, ou une ISO en lecture seule. Un disque
    /// modifiable est réservé à une seule VM : deux systèmes écrivant sur le même
    /// disque le corrompraient.
    pub fn open(path: &Path, read_only: bool) -> io::Result<Self> {
        if !read_only {
            return Self::open_layers(path, true, 0);
        }
        // Une ISO vient de l'extérieur : elle ne doit désigner aucun autre fichier.
        let mut file = open_file(path, false)?;
        match Footer::read(&mut file)? {
            Some(_) => Err(invalid("cette image dépend d'un instantané")),
            None => Self::raw(file, true),
        }
    }

    /// Ouvre en lecture seule un disque de Kernos, couches comprises.
    pub fn open_frozen(path: &Path) -> io::Result<Self> {
        Self::open_layers(path, false, 0)
    }

    fn raw(file: File, read_only: bool) -> io::Result<Self> {
        let size = file.metadata()?.len() / SECTOR_SIZE * SECTOR_SIZE;
        if size == 0 {
            return Err(invalid("image disque vide"));
        }
        Ok(Self {
            content: Content::File(file),
            size,
            read_only,
            layer: None,
            traffic: Arc::default(),
        })
    }

    /// `depth` couches sont déjà ouvertes au-dessus de celle-ci.
    fn open_layers(path: &Path, writable: bool, depth: usize) -> io::Result<Self> {
        if depth > MAX_LAYERS {
            return Err(invalid("trop d'instantanés empilés"));
        }
        let mut file = open_file(path, writable)?;
        let Some(footer) = Footer::read(&mut file)? else {
            return Self::raw(file, !writable);
        };
        let map = Map::read(&mut file, &footer)?;
        let parent = path.with_file_name(&footer.parent);
        let parent = Self::open_layers(&parent, false, depth + 1).map_err(|e| {
            let name = &footer.parent;
            io::Error::new(
                e.kind(),
                format!("{name}, dont ce disque dépend, est inutilisable : {e}"),
            )
        })?;
        if parent.size != footer.capacity {
            return Err(invalid("l'instantané n'a pas la taille du disque"));
        }
        Ok(Self {
            content: Content::File(file),
            size: footer.capacity,
            read_only: !writable,
            layer: Some(Layer {
                parent: Box::new(parent),
                map,
            }),
            traffic: Arc::default(),
        })
    }

    /// Fichier dont dépend cette image, si c'est une couche.
    pub fn parent(path: &Path) -> io::Result<Option<PathBuf>> {
        let footer = Footer::read(&mut open_file(path, false)?)?;
        Ok(footer.map(|footer| path.with_file_name(footer.parent)))
    }

    /// Verse une couche dans son parent, qui prend ensuite sa place et son nom.
    /// Aucune autre couche ne doit dépendre de ce parent.
    ///
    /// Une coupure à n'importe quel moment laisse le disque intact : la couche
    /// masque tout ce qui a déjà été versé. Il suffit alors de recommencer.
    ///
    /// Le contenu ne change pas, donc la date non plus.
    pub fn merge_into_parent(path: &Path) -> io::Result<()> {
        const CHUNK: u64 = 1 << 20;
        let mut file = open_file(path, false)?;
        let footer = Footer::read(&mut file)?.ok_or_else(|| invalid("ce n'est pas une couche"))?;
        let map = Map::read(&mut file, &footer)?;
        let parent_path = path.with_file_name(&footer.parent);
        let mut parent = Self::open_layers(&parent_path, true, 0)?;
        if parent.size != footer.capacity {
            return Err(invalid("l'instantané n'a pas la taille du disque"));
        }
        let mut buffer = vec![0; CHUNK as usize];
        for (run, _) in map.runs(0..footer.capacity).filter(|&(_, present)| present) {
            let mut at = run.start;
            while at < run.end {
                let part = &mut buffer[..(run.end - at).min(CHUNK) as usize];
                file.seek(SeekFrom::Start(at))?;
                file.read_exact(part)?;
                parent.write_at(at, part)?;
                at += part.len() as u64;
            }
        }
        parent.flush()?;
        if let Content::File(target) = &parent.content {
            target.set_modified(file.metadata()?.modified()?)?;
        }
        drop((parent, file));
        std::fs::rename(parent_path, path)
    }

    /// Capacité d'une image et place que son fichier occupe vraiment, en octets.
    /// Marche aussi pendant qu'une VM l'utilise.
    pub fn usage(path: &Path) -> io::Result<(u64, u64)> {
        let len = std::fs::metadata(path)?.len();
        let capacity = layer::capacity_from_len(len).unwrap_or(len);
        Ok((capacity, allocated_size(path)?))
    }

    /// Octets lus et écrits depuis l'ouverture.
    pub fn traffic(&self) -> Arc<Traffic> {
        self.traffic.clone()
    }

    /// Capacité, en octets.
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn sectors(&self) -> u64 {
        self.size / SECTOR_SIZE
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn check_bounds(&self, offset: u64, len: usize) -> io::Result<()> {
        match offset.checked_add(len as u64) {
            Some(end) if end <= self.size => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "accès au-delà de la fin du disque",
            )),
        }
    }

    pub fn read_at(&mut self, offset: u64, data: &mut [u8]) -> io::Result<()> {
        self.check_bounds(offset, data.len())?;
        self.traffic.receive(data.len());
        let file = match &mut self.content {
            Content::File(file) => file,
            Content::Memory(bytes) => {
                data.copy_from_slice(&bytes[offset as usize..][..data.len()]);
                return Ok(());
            }
            Content::Part { whole, start } => return lock(whole).read_at(*start + offset, data),
        };
        if let Some(layer) = &mut self.layer {
            return layer.read_at(file, offset, data);
        }
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(data)
    }

    pub fn write_at(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.check_bounds(offset, data.len())?;
        if self.read_only {
            return Err(io::ErrorKind::ReadOnlyFilesystem.into());
        }
        self.traffic.send(data.len());
        let file = match &mut self.content {
            Content::File(file) => file,
            Content::Memory(_) => return Err(io::ErrorKind::ReadOnlyFilesystem.into()),
            Content::Part { whole, start } => return lock(whole).write_at(*start + offset, data),
        };
        if let Some(layer) = &mut self.layer {
            return layer.write_at(file, offset, data);
        }
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(data)
    }

    /// Garantit que les écritures survivent à une coupure de courant.
    pub fn flush(&mut self) -> io::Result<()> {
        let file = match &mut self.content {
            Content::File(file) => file,
            Content::Memory(_) => return Ok(()),
            Content::Part { whole, .. } => return lock(whole).flush(),
        };
        file.sync_data()?;
        match &mut self.layer {
            Some(layer) if layer.is_dirty() => layer.write_map(file),
            _ => Ok(()),
        }
    }
}

impl DiskImage {
    /// Le contenu reste dans son fichier. S'il a changé entre-temps, reprendre le
    /// corromprait : la mémoire de la VM en garde une partie.
    pub fn store(&mut self, state: &mut Archive) -> state::Result {
        state.same(&self.size)?;
        if let Content::Part { whole, .. } = &self.content {
            return lock(whole).store(state);
        }
        if self.read_only {
            return Ok(());
        }
        let mut date = 0;
        if !state.is_loading() {
            date = self.date().map_err(|_| state::Error::DISK)?;
        }
        date.store(state)?;
        if state.is_loading() {
            let Content::File(file) = &self.content else {
                return Err(state::Error::MISMATCH);
            };
            let found = file.metadata().and_then(|metadata| metadata.modified());
            // Certains systèmes de fichiers arrondissent à 2 secondes.
            if found.map_or(0, seconds).abs_diff(date) > 2 {
                return Err(state::Error::CHANGED_DISK);
            }
        }
        Ok(())
    }

    /// Achève les écritures et donne au fichier sa date définitive : le fermer ne
    /// la changera plus.
    fn date(&mut self) -> io::Result<u64> {
        self.flush()?;
        let now = SystemTime::now();
        if let Content::File(file) = &self.content {
            file.set_modified(now)?;
        }
        Ok(seconds(now))
    }
}

impl Drop for DiskImage {
    fn drop(&mut self) {
        // Sinon, une VM arrêtée de force perdrait plus qu'avec une image brute.
        if self.layer.as_ref().is_some_and(Layer::is_dirty) {
            let _ = self.flush();
        }
    }
}

/// Une erreur d'écriture ne laisse rien d'incohérent : on continue après une panique.
fn lock(whole: &Mutex<DiskImage>) -> std::sync::MutexGuard<'_, DiskImage> {
    whole.lock().unwrap_or_else(PoisonError::into_inner)
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Copie un fichier sans écrire ses zones nulles.
fn copy_sparse(source: &mut File, target: &mut File) -> io::Result<()> {
    let mut buffer = vec![0; 1 << 20];
    source.seek(SeekFrom::Start(0))?;
    loop {
        let len = source.read(&mut buffer)?;
        if len == 0 {
            return Ok(());
        }
        for part in buffer[..len].chunks(64 << 10) {
            if part.iter().all(|&byte| byte == 0) {
                target.seek_relative(part.len() as i64)?;
            } else {
                target.write_all(part)?;
            }
        }
    }
}

fn open_file(path: &Path, writable: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(writable);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        options.share_mode(if writable { 0 } else { FILE_SHARE_READ });
    }
    options.open(path)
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
    use super::*;

    /// Image temporaire, supprimée à la fin du test.
    pub struct TempDisk(pub PathBuf);

    impl TempDisk {
        pub fn new(name: &str, size: u64) -> Self {
            let name = format!("vmstudio-{}-{name}.img", std::process::id());
            let path = crate::tests::temp_dir().join(name);
            DiskImage::create(&path, size).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDisk {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// La fin du disque tombe au milieu d'un bloc.
    const SIZE: usize = 300 * 1024 + 512;

    #[test]
    fn one_file_can_be_several_disks() {
        const AT: u64 = 100 * 1024;
        const END: u64 = SIZE as u64;
        let file = TempDisk::new("coupe", END);
        let open = || DiskImage::open(&file.0, false).unwrap();
        for bad in [0..513, 512..512, 0..END + 512, END..u64::MAX / 512 * 512] {
            assert!(open().split(&[0..512, bad]).is_err());
        }
        // Dans le désordre, et sans toucher au dernier secteur.
        let parts = open().split(&[0..AT, AT + 512..END - 512, AT..AT + 512]);
        let mut parts = parts.unwrap();
        let sizes: Vec<_> = parts.iter().map(DiskImage::size).collect();
        assert_eq!(sizes, [AT, END - AT - 1024, 512]);
        parts[0].write_at(AT - 4, &[1; 4]).unwrap();
        parts[2].write_at(0, &[2; 4]).unwrap();
        parts[1].write_at(0, &[3; 4]).unwrap();
        assert!(
            parts[0].write_at(AT - 4, &[3; 8]).is_err(),
            "déborde sur un autre"
        );
        assert!(parts[2].read_at(512, &mut [0]).is_err());
        parts[1].flush().unwrap();
        drop(parts);
        let mut joint = [0; 8];
        open().read_at(AT - 4, &mut joint).unwrap();
        assert_eq!(joint, [1, 1, 1, 1, 2, 2, 2, 2]);
        open().read_at(AT + 508, &mut joint).unwrap();
        assert_eq!(joint, [0, 0, 0, 0, 3, 3, 3, 3]);

        let image = TempDisk::new("insere", 1024);
        let mut content = DiskImage::open(&image.0, false).unwrap();
        content.write_at(1020, &[4; 4]).unwrap();
        drop(content);
        DiskImage::insert(&file.0, END - 1024, &image.0).unwrap();
        open().read_at(END - 8, &mut joint).unwrap();
        assert_eq!(joint, [0, 0, 0, 0, 4, 4, 4, 4]);
        assert!(DiskImage::insert(&file.0, END - 512, &image.0).is_err());
        DiskImage::grow(&file.0, 1 << 20).unwrap();
        assert_eq!(open().size(), 1 << 20);
        assert!(DiskImage::grow(&file.0, 512).is_err(), "perdrait la fin");
    }

    /// Dossier temporaire d'un disque « base » et de ses couches.
    struct Stack(PathBuf);

    impl Stack {
        fn new(name: &str) -> Self {
            let name = format!("vmstudio-{}-couches-{name}", std::process::id());
            let stack = Self(crate::tests::temp_dir().join(name));
            std::fs::create_dir_all(&stack.0).unwrap();
            DiskImage::create(&stack.path("base"), SIZE as u64).unwrap();
            stack
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn layer(&self, name: &str, parent: &str) {
            DiskImage::create_layer(&self.path(name), &self.path(parent)).unwrap();
        }

        fn content(&self, name: &str) -> Vec<u8> {
            let mut data = vec![0; SIZE];
            let mut disk = DiskImage::open_frozen(&self.path(name)).unwrap();
            disk.read_at(0, &mut data).unwrap();
            data
        }

        /// Écrit à des places et des tailles variées ; renvoie le contenu attendu,
        /// déjà comparé à ce que donne une réouverture.
        fn scribble(&self, name: &str, mut seed: u32) -> Vec<u8> {
            let mut expected = self.content(name);
            let mut random = |limit: usize| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as usize % limit
            };
            let mut disk = DiskImage::open(&self.path(name), false).unwrap();
            for _ in 0..12 {
                let offset = random(SIZE);
                let len = 1 + random((SIZE - offset).min(20_000));
                let data = vec![1 + random(255) as u8; len];
                disk.write_at(offset as u64, &data).unwrap();
                expected[offset..offset + len].copy_from_slice(&data);
                let mut read = vec![0; SIZE];
                disk.read_at(0, &mut read).unwrap();
                assert!(read == expected, "{name} : relecture différente");
            }
            drop(disk);
            assert!(self.content(name) == expected, "{name} : réouverture");
            expected
        }
    }

    impl Drop for Stack {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn layers_never_change_what_they_cover() {
        let stack = Stack::new("lecture");
        for seed in 1..=8 {
            let base = stack.scribble("base", seed);
            stack.layer("a", "base");
            assert!(stack.content("a") == base);
            let a = stack.scribble("a", seed + 100);
            stack.layer("b", "a");
            let b = stack.scribble("b", seed + 200);
            assert!(stack.content("base") == base && stack.content("a") == a);

            // Verser « a » dans la base ne change ni « a », ni « b » posé dessus.
            DiskImage::merge_into_parent(&stack.path("a")).unwrap();
            assert!(!stack.path("base").exists());
            assert_eq!(DiskImage::parent(&stack.path("a")).unwrap(), None);
            assert!(stack.content("a") == a && stack.content("b") == b);

            // Même chose quand le parent est lui aussi une couche.
            stack.layer("c", "b");
            let c = stack.scribble("c", seed + 300);
            DiskImage::merge_into_parent(&stack.path("c")).unwrap();
            let parent = DiskImage::parent(&stack.path("c")).unwrap();
            assert_eq!(parent, Some(stack.path("a")));
            assert!(stack.content("c") == c && stack.content("a") == a);

            std::fs::remove_file(stack.path("c")).unwrap();
            std::fs::rename(stack.path("a"), stack.path("base")).unwrap();
        }
    }

    #[test]
    fn a_disk_changed_during_a_pause_is_refused() {
        let disk = Stack::new("pause");
        let path = disk.path("a");
        DiskImage::create(&path, 1 << 20).unwrap();
        let mut image = DiskImage::open(&path, false).unwrap();
        image.write_at(0, b"avant").unwrap();
        let mut state = Archive::saving();
        image.store(&mut state).unwrap();
        drop(image);
        let bytes = state.into_bytes();
        let resume = || {
            let mut image = DiskImage::open(&path, false).unwrap();
            image.store(&mut Archive::loading(bytes.clone()))
        };
        assert_eq!(resume(), Ok(()));
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(later).unwrap();
        drop(file);
        assert_eq!(resume(), Err(state::Error::CHANGED_DISK));
    }

    #[test]
    fn power_cut_only_loses_unflushed_writes() {
        let stack = Stack::new("coupure");
        let mut expected = stack.scribble("base", 7);
        stack.layer("a", "base");
        let mut disk = DiskImage::open(&stack.path("a"), false).unwrap();
        disk.write_at(0, &[1; 5000]).unwrap();
        disk.flush().unwrap();
        disk.write_at(100_000, &[2; 5000]).unwrap();
        // La carte en mémoire disparaît avec le courant.
        disk.layer = None;
        drop(disk);
        expected[..5000].fill(1);
        assert!(stack.content("a") == expected);
    }

    #[test]
    fn interrupted_merge_can_be_resumed() {
        let stack = Stack::new("versement");
        stack.scribble("base", 3);
        stack.layer("a", "base");
        let a = stack.scribble("a", 4);
        // Versement coupé après le premier morceau.
        let mut file = open_file(&stack.path("a"), false).unwrap();
        let footer = Footer::read(&mut file).unwrap().unwrap();
        let map = Map::read(&mut file, &footer).unwrap();
        drop(file);
        let (run, _) = map.runs(0..SIZE as u64).find(|run| run.1).unwrap();
        let mut base = DiskImage::open(&stack.path("base"), false).unwrap();
        base.write_at(run.start, &a[run.start as usize..run.end as usize])
            .unwrap();
        drop(base);
        assert!(stack.content("a") == a);
        DiskImage::merge_into_parent(&stack.path("a")).unwrap();
        assert!(stack.content("a") == a);
    }

    #[test]
    fn guests_cannot_forge_a_layer() {
        let stack = Stack::new("imitation");
        std::fs::write(stack.path("secret"), vec![42; SIZE]).unwrap();
        stack.layer("modele", "secret");
        let model = std::fs::read(stack.path("modele")).unwrap();
        // Un invité peut écrire ce pied de page à la fin de son disque.
        let footer = &model[model.len() - 4104..];
        let mut disk = DiskImage::open(&stack.path("base"), false).unwrap();
        disk.write_at(SIZE as u64 - 4104, footer).unwrap();
        drop(disk);
        assert_eq!(DiskImage::parent(&stack.path("base")).unwrap(), None);
        // Une couche présentée comme une ISO est refusée.
        assert!(DiskImage::open(&stack.path("modele"), true).is_err());
    }

    #[test]
    fn broken_layers_are_refused() {
        let stack = Stack::new("cassees");
        stack.layer("a", "base");
        let mut disk = DiskImage::open(&stack.path("a"), false).unwrap();
        assert!(disk.write_at(SIZE as u64 - 1, &[0; 2]).is_err());
        assert!(disk.read_at(u64::MAX, &mut [0; 2]).is_err());
        assert!(DiskImage::open(&stack.path("a"), false).is_err(), "partagé");
        drop(disk);
        std::fs::remove_file(stack.path("base")).unwrap();
        let error = DiskImage::open(&stack.path("a"), false).err().unwrap();
        assert!(error.to_string().starts_with("base,"), "{error}");
        // Une couche qui se désigne elle-même.
        std::fs::rename(stack.path("a"), stack.path("base")).unwrap();
        assert!(DiskImage::open_frozen(&stack.path("base")).is_err());
    }

    #[test]
    fn new_layers_are_empty_and_show_their_capacity() {
        const SPAN: u64 = 128 << 20;
        let stack = Stack::new("capacite");
        for size in [4096, SPAN - 4096, SPAN, SPAN + 4096, 64 << 30] {
            DiskImage::create(&stack.path("grand"), size).unwrap();
            stack.layer("a", "grand");
            let in_use = DiskImage::open(&stack.path("a"), false).unwrap();
            let (capacity, used) = DiskImage::usage(&stack.path("a")).unwrap();
            assert_eq!(capacity, size);
            assert!(used <= 256 << 10, "couche non creuse : {used}");
            drop(in_use);
            for name in ["a", "grand"] {
                std::fs::remove_file(stack.path(name)).unwrap();
            }
        }
    }
}
