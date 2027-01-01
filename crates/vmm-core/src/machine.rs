//! Assemblage d'une machine et exécution de ses vCPU, chacun dans son thread.

use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use vm_memory::{
    Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion, GuestRegionMmap,
};
use vmm_devices::state::{self, Archive, Stored};
use vmm_devices::{
    Acceleration, AudioOutput, Block, BootScreen, DiskImage, Fs, Gpu, Input, IntelNet, IoApic,
    IrqLine, KeyboardReset, LinkWriter, Metered, Net, PciBus, PciConfigPorts, PciDevice, PciWindow,
    PmTimer, Port, PortEvent, PortWriter, PowerControl, PowerEvent, Priority, Rom, Rtc, Sata,
    SataDrive, SerialLink, SerialPort, SharedFolder, Sound, TpmChip, Traffic, Usb, UsbPorts,
    VirtioDevice, VirtioPci,
};
use vmm_hypervisor::{
    ClockFrequencies, CpuidResult, ExitHandler, GuestRam, Hypervisor, Vcpu, VcpuExit, VcpuHandle,
    Vm, VmConfig,
};
use vmm_net::{Mac, NetBackend};
use vmm_tpm::Tpm;

use crate::acpi::Hardware;
use crate::bus::{Bus, BusError};
use crate::demo::{self, Demo, HYPERVISOR_SIGNATURE};
use crate::display::{Display, Framebuffer, Graphics};
use crate::pause::{self, Draft, Parts};
use crate::{acpi, boot, firmware, linux, memory, topology, uefi};

/// Au-delà, rien n'a été essayé.
pub const MAX_CPUS: u32 = 16;

const CPUID_FEATURES: u32 = 1;
const CPUID_POWER: u32 = 6;
const CPUID_ALWAYS_RUNNING_APIC_TIMER: u32 = 1 << 2;
const CPUID_TSC_CLOCK: u32 = 0x15;
const CPUID_HYPERVISOR_PRESENT: u32 = 1 << 31;
const CPUID_HYPERVISOR_BASE: u32 = 0x4000_0000;
const CPUID_HYPERVISOR_NEXT: u32 = CPUID_HYPERVISOR_BASE + 1;
const CPUID_HYPERVISOR_LAST: u32 = 0x4FFF_FFFF;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Hypervisor(#[from] vmm_hypervisor::Error),
    #[error(transparent)]
    Bus(#[from] BusError),
    #[error("taille de mémoire invalide : {0} Mio")]
    InvalidMemorySize(u64),
    #[error("nombre de processeurs invalide : {0} (de 1 à {MAX_CPUS})")]
    InvalidCpuCount(u32),
    #[error("allocation de la RAM invité impossible : {0}")]
    Allocation(String),
    #[error("le programme invité ne tient pas en RAM")]
    GuestImageTooLarge,
    #[error("noyau Linux invalide : {0}")]
    InvalidKernel(&'static str),
    #[error("firmware UEFI invalide : {0}")]
    InvalidFirmware(&'static str),
    #[error("le firmware UEFI demande au moins {0} Mio de mémoire")]
    FirmwareNeedsMemory(u64),
    #[error("ligne de commande du noyau trop longue ou invalide")]
    InvalidCommandLine,
    #[error("cette machine n'a pas de bus PCI, ou il est plein")]
    NoPciSlot,
    #[error(
        "résolution {0}x{1} refusée : au moins 640x480, une largeur multiple de 8, et au plus \
         16 millions de pixels"
    )]
    InvalidResolution(u32, u32),
    #[error("création du réseau impossible : {0}")]
    Network(io::Error),
    #[error("création d'un thread de la VM impossible : {0}")]
    Thread(#[from] io::Error),
    #[error("la mise en pause a échoué : {0}")]
    Pause(io::Error),
    #[error("une VM avec l'accélération 3D ne peut pas se mettre en pause")]
    AcceleratedPause,
    #[error("retirez d'abord la clé USB branchée à la VM, après l'y avoir éjectée")]
    UsbPause,
    #[error(
        "l'accélération 3D ne démarre pas : {0}. Mettez à jour le pilote de la carte graphique, ou \
         désactivez l'accélération pour cette VM"
    )]
    Acceleration(io::Error),
    #[error("la reprise a échoué : {0}")]
    Resume(io::Error),
    #[error(
        "cette pause vient d'une autre version de Kernos, d'un autre PC, ou d'une VM dont les \
         réglages ont changé"
    )]
    ForeignPause,
    #[error("la reprise a échoué : {0}")]
    State(state::Error),
    #[error("le thread d'un vCPU s'est arrêté brutalement")]
    VcpuPanicked,
}

// Écrit à la main : `#[from]` ferait aussi de l'erreur une cause, affichée deux fois.
impl From<state::Error> for Error {
    fn from(error: state::Error) -> Self {
        Self::State(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// L'invité a exécuté `HLT` ; sans interruptions, rien ne peut le réveiller.
    Halted,
    /// Triple faute de l'invité.
    Crashed,
    /// Arrêt demandé par l'hôte.
    Stopped,
    /// L'invité s'est éteint proprement (ACPI).
    PoweredOff,
    /// L'invité demande un redémarrage.
    Rebooting,
    /// La machine attend dans un fichier, voir [`MachineControl::pause`].
    Paused,
}

/// Noyau à démarrer directement, sans firmware.
#[derive(Clone, Copy)]
pub struct LinuxBoot<'a> {
    /// Contenu d'un `bzImage`.
    pub kernel: &'a [u8],
    pub initrd: Option<&'a [u8]>,
    pub cmdline: &'a str,
}

/// Machine prête à démarrer.
pub struct Machine {
    // Ordre de destruction : les vCPU avant la VM.
    /// Le premier démarre la machine ; l'invité réveille les autres.
    vcpus: Vec<Box<dyn Vcpu>>,
    vm: Box<dyn Vm>,
    system: SystemBus,
    pci: Option<Arc<Mutex<PciBus>>>,
    /// Adresse initiale du prochain BAR ; l'invité peut les déplacer.
    next_bar: u32,
    serial: Arc<Mutex<SerialPort>>,
    power: PowerControl,
    disks: Vec<Arc<Traffic>>,
    /// Commun à toutes les cartes réseau.
    network: Arc<Traffic>,
    has_com2: bool,
    has_tpm: bool,
    has_touch: bool,
    /// Ses images vivent dans la carte de l'hôte : elle ne peut pas être mise en
    /// pause.
    is_accelerated: bool,
    /// Deuxième fenêtre pour les BAR PCI, si une carte en a besoin.
    high_window: Option<Range<u64>>,
    usb: Option<UsbPorts>,
    screen: Option<Framebuffer>,
}

impl Machine {
    /// Machine nue à un processeur, sans interruptions : `HLT` y met fin à l'exécution.
    ///
    /// `serial_output` reçoit ce que l'invité écrit sur COM1.
    pub fn new(
        hypervisor: &dyn Hypervisor,
        memory_mib: u64,
        serial_output: Box<dyn Write + Send>,
    ) -> Result<Self, Error> {
        Self::build(hypervisor, 1, memory_mib, serial_output, None, false)
    }

    /// Machine capable de démarrer Linux ou un firmware UEFI : APIC, IOAPIC,
    /// bus PCI et arrêt par ACPI.
    pub fn new_pc(
        hypervisor: &dyn Hypervisor,
        cpus: u32,
        memory_mib: u64,
        serial_output: Box<dyn Write + Send>,
    ) -> Result<Self, Error> {
        let clocks = hypervisor.clock_frequencies()?;
        Self::build(
            hypervisor,
            cpus,
            memory_mib,
            serial_output,
            Some(clocks),
            false,
        )
    }

    /// Même machine que [`Self::new_pc`], faite de matériel dont Windows a déjà
    /// les pilotes : horloges de Hyper-V, clavier et pointeur USB, carte réseau
    /// Intel. Ses disques se branchent avec [`Self::attach_sata`].
    pub fn new_windows_pc(
        hypervisor: &dyn Hypervisor,
        cpus: u32,
        memory_mib: u64,
        serial_output: Box<dyn Write + Send>,
    ) -> Result<Self, Error> {
        let clocks = hypervisor.clock_frequencies()?;
        Self::build(
            hypervisor,
            cpus,
            memory_mib,
            serial_output,
            Some(clocks),
            true,
        )
    }

    /// `clocks` n'est fourni que pour une machine dotée d'interruptions.
    fn build(
        hypervisor: &dyn Hypervisor,
        cpus: u32,
        memory_mib: u64,
        serial_output: Box<dyn Write + Send>,
        clocks: Option<ClockFrequencies>,
        windows: bool,
    ) -> Result<Self, Error> {
        if !(1..=MAX_CPUS).contains(&cpus) {
            return Err(Error::InvalidCpuCount(cpus));
        }
        let memory = memory::allocate(memory_mib)?;
        let vm = hypervisor.create_vm(VmConfig {
            vcpu_count: cpus,
            local_apic: clocks.is_some(),
            hyper_v: windows,
        })?;
        map_memory(vm.as_ref(), &memory)?;

        let mut ports = Bus::default();
        let mut mmio = Bus::default();
        let power = PowerControl::default();
        let mut ioapic = None;
        let mut pci = None;
        if clocks.is_some() {
            let controller = Arc::new(IoApic::new(vm.interrupt_controller()));
            mmio.insert(
                IoApic::BASE.into(),
                IoApic::LEN,
                Box::new(controller.clone()),
            )?;
            ioapic = Some(controller);
            ports.insert(
                PowerControl::BASE.into(),
                PowerControl::LEN,
                Box::new(power.clone()),
            )?;
            ports.insert(
                PmTimer::BASE.into(),
                PmTimer::LEN,
                Box::<PmTimer>::default(),
            )?;
            ports.insert(
                KeyboardReset::BASE.into(),
                KeyboardReset::LEN,
                Box::new(KeyboardReset(power.clone())),
            )?;
            let rtc = if windows {
                Rtc::local_time()
            } else {
                Rtc::default()
            };
            ports.insert(Rtc::BASE.into(), Rtc::LEN, Box::new(rtc))?;
            let bus = Arc::new(Mutex::new(PciBus::new()));
            ports.insert(
                PciConfigPorts::BASE.into(),
                PciConfigPorts::LEN,
                Box::new(PciConfigPorts(bus.clone())),
            )?;
            let base = memory::MMIO_HOLE_START;
            let window = PciWindow {
                bus: bus.clone(),
                base,
            };
            mmio.insert(base, memory::PCI_WINDOW_END - base, Box::new(window))?;
            pci = Some(bus);
        }
        let irq = ioapic.clone().map(|ioapic| IrqLine {
            ioapic,
            pin: acpi::COM1_IRQ.into(),
        });
        let serial = Arc::new(Mutex::new(SerialPort::new(serial_output, irq)));
        ports.insert(
            SerialPort::COM1.into(),
            SerialPort::LEN,
            Box::new(serial.clone()),
        )?;
        Ok(Self {
            vcpus: (0..cpus)
                .map(|index| vm.create_vcpu(index))
                .collect::<Result<_, _>>()?,
            vm,
            system: SystemBus {
                memory,
                ports,
                mmio,
                ioapic,
                playing: Arc::default(),
                cpus,
                clocks,
                windows,
            },
            pci,
            next_bar: memory::MMIO_HOLE_START as u32,
            serial,
            power,
            disks: Vec::new(),
            network: Arc::default(),
            has_com2: false,
            has_tpm: false,
            is_accelerated: false,
            has_touch: false,
            high_window: None,
            usb: None,
            screen: None,
        })
    }

    /// Bus MMIO, pour brancher des périphériques avant le démarrage.
    pub fn mmio_bus(&mut self) -> &mut Bus {
        &mut self.system.mmio
    }

    /// Branche un disque VirtIO, visible comme `/dev/vda` puis `/dev/vdb`, etc.
    /// La machine doit venir de [`Self::new_pc`].
    pub fn attach_disk(&mut self, disk: DiskImage) -> Result<(), Error> {
        self.disks.push(disk.traffic());
        self.attach(Block::new(disk))
    }

    /// Branche une carte réseau sur `network`, voir [`crate::net`]. La machine
    /// doit venir de [`Self::new_pc`].
    pub fn attach_network(
        &mut self,
        Mac(mac): Mac,
        network: Box<dyn NetBackend>,
    ) -> Result<(), Error> {
        let network = Metered::new(network, self.network.clone());
        if self.system.windows {
            let controller = self.vm.interrupt_controller();
            let card = IntelNet::new(mac, network, &self.system.memory, controller)?;
            return self.plug(Box::new(card), IntelNet::BAR_SIZE);
        }
        self.attach(Net::new(mac, network))
    }

    /// Branche une carte son, dont `output` reçoit le son. La machine doit venir
    /// de [`Self::new_pc`] ou de [`Self::new_windows_pc`].
    pub fn attach_sound(&mut self, output: impl AudioOutput) -> Result<(), Error> {
        let ioapic = self.system.ioapic.clone().ok_or(Error::NoPciSlot)?;
        let line = IrqLine {
            ioapic,
            pin: acpi::PCI_IRQ.into(),
        };
        let controller = self.vm.interrupt_controller();
        let card = Sound::new(output, &self.system.memory, controller, line)?;
        self.system.playing = card.playing();
        self.plug(Box::new(card), Sound::BAR_SIZE)
    }

    /// Partage un dossier de l'hôte, que l'invité monte avec
    /// `mount -t virtiofs partage /mnt`. La machine doit venir de [`Self::new_pc`].
    pub fn attach_share(&mut self, folder: SharedFolder) -> Result<(), Error> {
        self.attach(Fs::new(folder))
    }

    /// Ouvre un tube vers un programme de l'invité, qui le trouve sous
    /// `/dev/virtio-ports/<name>`. La machine doit venir de [`Self::new_pc`].
    pub fn attach_port(
        &mut self,
        name: &'static str,
        on_event: impl FnMut(PortEvent) + Send + 'static,
    ) -> Result<PortWriter, Error> {
        let (port, writer) = Port::new(name, on_event);
        self.attach(port)?;
        Ok(writer)
    }

    /// Ouvre un tube vers un programme de l'invité à travers un second port série,
    /// dont Windows a le pilote. La machine doit venir de [`Self::new_pc`] ou de
    /// [`Self::new_windows_pc`].
    pub fn attach_link(
        &mut self,
        on_event: impl FnMut(PortEvent) + Send + 'static,
    ) -> Result<LinkWriter, Error> {
        let ioapic = self.system.ioapic.clone().ok_or(Error::NoPciSlot)?;
        let irq = IrqLine {
            ioapic,
            pin: acpi::COM2_IRQ.into(),
        };
        let (link, writer) = SerialLink::new(irq, on_event)?;
        self.system
            .ports
            .insert(SerialLink::BASE.into(), SerialLink::LEN, Box::new(link))?;
        self.has_com2 = true;
        Ok(writer)
    }

    /// Branche une puce de sécurité. La machine doit venir de [`Self::new_pc`] ou de
    /// [`Self::new_windows_pc`].
    pub fn attach_tpm(&mut self, tpm: Tpm) -> Result<(), Error> {
        let chip = Box::new(TpmChip::new(tpm));
        self.system.mmio.insert(TpmChip::BASE, TpmChip::LEN, chip)?;
        self.has_tpm = true;
        Ok(())
    }

    /// Active le démarrage sécurisé : le firmware de [`uefi::firmware`] ne démarre
    /// alors que des systèmes signés par Microsoft. Il repart des mêmes clés à chaque
    /// démarrage, quoi que l'invité en ait fait.
    pub fn secure_boot(&mut self) -> Result<(), Error> {
        let keys = uefi::secure_boot_keys();
        let len = keys.len() as u64;
        let rom = Box::new(Rom(keys));
        Ok(self.system.mmio.insert(uefi::KEYS_ADDR, len, rom)?)
    }

    /// Le pointeur de [Self::attach_display] sera un écran tactile, le seul
    /// qu'Android accepte sans capturer la souris de l'hôte.
    pub fn use_touch(&mut self) {
        self.has_touch = true;
    }

    /// Branche un écran, un clavier et un pointeur. La machine doit venir de
    /// [`Self::new_pc`] ; seul un firmware UEFI sait allumer l'écran.
    pub fn attach_display(
        &mut self,
        width: u32,
        height: u32,
        graphics: Graphics,
    ) -> Result<Display, Error> {
        let bus = self.pci.clone().ok_or(Error::NoPciSlot)?;
        let resizable = !matches!(graphics, Graphics::Fixed);
        let framebuffer = Framebuffer::new(width, height, resizable)?;
        let region = framebuffer.memory.iter().next();
        let ram = guest_ram(region.expect("l'image a sa propre mémoire"));
        let boot = BootScreen {
            // SAFETY: garanti par `guest_ram`.
            image: unsafe { self.vm.movable_ram(ram) },
            window: memory::MMIO_HOLE_START..memory::PCI_WINDOW_END,
            width,
            height,
        };
        let mut size = None;
        if resizable {
            let (card, resizer) = Gpu::new(boot, framebuffer.live.clone());
            match graphics {
                Graphics::Accelerated(options) => self.attach_accelerated(card, options)?,
                _ => self.attach(card)?,
            }
            size = Some(resizer);
        } else {
            let card = vmm_devices::Display::new(&boot);
            if !bus.lock().unwrap().add(Box::new(card), 0) {
                return Err(Error::NoPciSlot);
            }
        }
        let (keyboard, pointer) = if self.system.windows {
            let mut usb = self.usb_controller();
            let input = usb.attach_input();
            self.plug(Box::new(usb), Usb::BAR_SIZE)?;
            input
        } else {
            let (device, keyboard) = Input::keyboard();
            self.attach(device)?;
            let (device, pointer) = if self.has_touch {
                Input::touch()
            } else {
                Input::pointer()
            };
            self.attach(device)?;
            (keyboard, pointer)
        };
        self.screen = Some(framebuffer.clone());
        Ok(Display {
            framebuffer,
            keyboard,
            pointer,
            touch: self.has_touch,
            size,
        })
    }

    fn usb_controller(&mut self) -> Usb {
        let usb = Usb::new(&self.system.memory, self.vm.interrupt_controller());
        self.usb = Some(usb.ports());
        usb
    }

    /// Donne à la machine des prises où brancher des clés USB pendant qu'elle
    /// tourne. Elle doit venir de [`Self::new_pc`] ou de [`Self::new_windows_pc`],
    /// et avoir déjà son écran.
    pub fn attach_usb(&mut self) -> Result<UsbPorts, Error> {
        if self.usb.is_none() {
            let usb = self.usb_controller();
            self.plug(Box::new(usb), Usb::BAR_SIZE)?;
        }
        Ok(self.usb.clone().expect("posé juste avant"))
    }

    #[cfg(windows)]
    fn attach_accelerated(&mut self, card: Gpu, options: Acceleration) -> Result<(), Error> {
        self.is_accelerated = true;
        let window = options.vulkan.then(|| {
            let place = memory::high_window(&self.system.memory);
            self.high_window = Some(place.clone());
            (self.vm.card_window(), place)
        });
        let result = self.attach(vmm_devices::Gpu3d::new(card, options, window));
        result.map_err(|error| match error {
            Error::Thread(error) => Error::Acceleration(error),
            error => error,
        })?;
        let bus = self.pci.as_ref().ok_or(Error::NoPciSlot)?;
        bus.lock().unwrap().move_last_to_card_slot();
        Ok(())
    }

    #[cfg(not(windows))]
    fn attach_accelerated(&mut self, _: Gpu, _: Acceleration) -> Result<(), Error> {
        Err(Error::Acceleration(io::ErrorKind::Unsupported.into()))
    }

    fn attach<D: VirtioDevice>(&mut self, device: D) -> Result<(), Error> {
        let device = VirtioPci::new(
            device,
            self.system.memory.clone(),
            self.vm.interrupt_controller(),
        )?;
        self.plug(Box::new(device), VirtioPci::BAR_SIZE)
    }

    fn plug(&mut self, device: Box<dyn PciDevice>, bar_size: u32) -> Result<(), Error> {
        let bus = self.pci.as_ref().ok_or(Error::NoPciSlot)?;
        // Un BAR est aligné sur sa propre taille.
        let bar = self.next_bar.next_multiple_of(bar_size);
        if !bus.lock().unwrap().add(device, bar) {
            return Err(Error::NoPciSlot);
        }
        self.next_bar = bar + bar_size;
        Ok(())
    }

    /// Branche des disques et des lecteurs de DVD sur un contrôleur SATA, dont
    /// Windows a déjà le pilote. La machine doit venir de [`Self::new_pc`] ou de
    /// [`Self::new_windows_pc`].
    pub fn attach_sata(&mut self, drives: Vec<SataDrive>) -> Result<(), Error> {
        if drives.len() > Sata::MAX_DRIVES {
            return Err(Error::NoPciSlot);
        }
        for drive in &drives {
            let (SataDrive::Disk(image) | SataDrive::Dvd(image)) = drive;
            self.disks.push(image.traffic());
        }
        let controller = self.vm.interrupt_controller();
        let sata = Sata::new(drives, &self.system.memory, controller)?;
        self.plug(Box::new(sata), Sata::BAR_SIZE)
    }

    pub fn load_demo(&mut self, demo: Demo) -> Result<(), Error> {
        match demo {
            Demo::RealMode => {
                self.load_real_mode(&demo::real_mode_program())?;
            }
            Demo::LongMode => {
                self.write_image(demo::LONG_MODE_ENTRY, &demo::long_mode_program())?;
                boot::enter_long_mode(
                    self.vcpus[0].as_mut(),
                    &self.system.memory,
                    demo::LONG_MODE_ENTRY,
                    0,
                )?;
            }
        }
        Ok(())
    }

    /// Prépare un noyau Linux ; la machine doit venir de [`Self::new_pc`].
    pub fn load_linux(&mut self, boot: LinuxBoot) -> Result<(), Error> {
        let memory = &self.system.memory;
        let entry = linux::load(memory, &self.tables(), boot)?;
        boot::enter_long_mode(
            self.vcpus[0].as_mut(),
            memory,
            entry,
            linux::BOOT_PARAMS_ADDR,
        )
    }

    /// Prépare un firmware UEFI, qui cherchera un système sur les disques dans
    /// l'ordre où ils sont branchés ; la machine doit venir de [`Self::new_pc`].
    pub fn load_firmware(&mut self, image: &[u8]) -> Result<(), Error> {
        let entry = firmware::load(&self.system.memory, &self.tables(), image)?;
        let start_info = firmware::START_INFO_ADDR as u32;
        boot::enter_protected_mode(self.vcpus[0].as_mut(), entry, start_info)?;
        Ok(())
    }

    /// Charge un programme 16 bits à 0x1000 et y place le premier vCPU en mode réel.
    pub fn load_real_mode(&mut self, program: &[u8]) -> Result<(), Error> {
        self.write_image(demo::REAL_MODE_ENTRY.into(), program)?;
        boot::enter_real_mode(self.vcpus[0].as_mut(), demo::REAL_MODE_ENTRY)?;
        Ok(())
    }

    /// Remet la machine là où [`MachineControl::pause`] l'a laissée, au lieu de
    /// charger un système. Elle doit être neuve, et assemblée de la même façon.
    ///
    /// Le fichier disparaît : les disques vont changer, et il ne leur
    /// correspondrait plus.
    pub fn resume(&mut self, path: &Path) -> Result<(), Error> {
        let mut file = pause::open(path).map_err(Error::Resume)?;
        let parts = pause::read_parts(&mut file, &self.identity())?;
        if parts.vcpus.len() != self.vcpus.len() {
            return Err(Error::ForeignPause);
        }
        for memory in self.memories() {
            pause::read_memory(&mut file, memory).map_err(Error::Resume)?;
        }
        drop(file);
        self.vm.restore_time(parts.time)?;
        for (vcpu, state) in self.vcpus.iter_mut().zip(&parts.vcpus) {
            vcpu.restore(state)?;
        }
        // L'IOAPIC d'abord : un appareil peut s'en servir dès son retour.
        let buses = [
            (&mut self.system.mmio, parts.mmio),
            (&mut self.system.ports, parts.ports),
        ];
        for (bus, bytes) in buses {
            let mut state = Archive::loading(bytes);
            bus.store(&mut state)?;
            if !state.is_finished() {
                return Err(state::Error::MISMATCH.into());
            }
        }
        std::fs::remove_file(path).map_err(Error::Resume)
    }

    /// Enregistre la machine, dont les vCPU sont à l'arrêt. Elle ne peut plus
    /// servir ensuite.
    fn pause(&mut self, draft: Draft) -> Result<(), Error> {
        let mut parts = Parts::default();
        // Un appareil termine ses travaux en cours, ce qui peut changer la
        // mémoire, l'IOAPIC et les APIC : tout cela vient après.
        for (bus, bytes) in [
            (&mut self.system.ports, &mut parts.ports),
            (&mut self.system.mmio, &mut parts.mmio),
        ] {
            let mut state = Archive::saving();
            bus.store(&mut state)
                .map_err(|e| Error::Pause(io::Error::other(e)))?;
            *bytes = state.into_bytes();
        }
        parts.time = self.vm.freeze_time()?;
        for vcpu in &self.vcpus {
            parts.vcpus.push(vcpu.save()?);
        }
        let result = draft.finish(|file| {
            pause::write_parts(file, &self.identity(), &mut parts)?;
            self.memories()
                .try_for_each(|memory| pause::write_memory(file, memory))
        });
        result.map_err(Error::Pause)
    }

    /// Ce qui doit rester pareil d'une pause à la reprise.
    fn identity(&self) -> Vec<u64> {
        let mut identity = vec![
            processor_model(),
            self.system.windows.into(),
            self.has_com2.into(),
            self.has_tpm.into(),
        ];
        for region in self.memories().flat_map(GuestMemoryBackend::iter) {
            identity.extend([region.start_addr().0, region.len()]);
        }
        identity
    }

    /// La RAM, puis l'écran.
    fn memories(&self) -> impl Iterator<Item = &GuestMemoryMmap> {
        let screen = self.screen.iter();
        let screen = screen.flat_map(|screen| [&screen.memory, screen.live.memory()]);
        std::iter::once(&self.system.memory).chain(screen)
    }

    fn tables(&self) -> Vec<u8> {
        acpi::build_tables(Hardware {
            cpus: self.vcpus.len() as u32,
            has_com2: self.has_com2,
            has_tpm: self.has_tpm,
            high_window: self
                .high_window
                .as_ref()
                .map(|range| (range.start, range.end)),
        })
    }

    fn write_image(&self, addr: u64, image: &[u8]) -> Result<(), Error> {
        self.system
            .memory
            .write_slice(image, GuestAddress(addr))
            .map_err(|_| Error::GuestImageTooLarge)
    }

    pub fn start(self) -> Result<RunningMachine, Error> {
        let control = MachineControl {
            stop: Arc::default(),
            draft: Arc::default(),
            is_accelerated: self.is_accelerated,
            usb: self.usb.clone(),
            memory_len: self
                .memories()
                .flat_map(GuestMemoryBackend::iter)
                .map(GuestMemoryRegion::len)
                .sum(),
            finished: Arc::default(),
            handles: self.vcpus.iter().map(|vcpu| vcpu.handle()).collect(),
            serial: self.serial.clone(),
            disks: self.disks.as_slice().into(),
            network: self.network.clone(),
        };
        let shared = control.clone();
        let thread = thread::Builder::new()
            .name("vcpu0".into())
            .spawn(move || self.run(&shared))?;
        Ok(RunningMachine {
            control,
            thread: Some(thread),
        })
    }

    /// Va jusqu'à l'arrêt, puis jusqu'au bout d'une mise en pause.
    fn run(mut self, control: &MachineControl) -> Result<StopReason, Error> {
        // Déclaré après la machine, donc levé avant la destruction des vCPU.
        let _finished = RaiseOnDrop(&control.finished);
        let reason = self.run_vcpus(control);
        let draft = control.draft.lock().unwrap().take();
        match (reason?, draft) {
            (StopReason::Stopped, Some(draft)) => match self.power.event() {
                // Un autre vCPU l'a demandé au même moment.
                Some(event) => Ok(event.into()),
                None => self.pause(draft).map(|()| StopReason::Paused),
            },
            (reason, _) => Ok(reason),
        }
    }

    /// Exécute le premier vCPU ici et les autres dans leur propre thread. Le
    /// premier qui s'arrête donne la raison, et arrête tous les autres.
    fn run_vcpus(&mut self, control: &MachineControl) -> Result<StopReason, Error> {
        let (vcpus, system, power) = (&mut self.vcpus, &self.system, &self.power);
        let outcome = OnceLock::new();
        let run = |vcpu: &mut dyn Vcpu| {
            let _others = StopOnDrop(control);
            // Seule la première raison compte : les autres en découlent.
            let _ = outcome.set(run_vcpu(vcpu, system, power, &control.stop));
        };
        let (first, others) = vcpus.split_first_mut().expect("au moins un vCPU");
        thread::scope(|scope| {
            for (i, vcpu) in others.iter_mut().enumerate() {
                let thread = thread::Builder::new().name(format!("vcpu{}", i + 1));
                if let Err(error) = thread.spawn_scoped(scope, || run(vcpu.as_mut())) {
                    let _others = StopOnDrop(control);
                    let _ = outcome.set(Err(error.into()));
                    return;
                }
            }
            run(first.as_mut());
        });
        outcome.into_inner().expect("chaque vCPU donne sa raison")
    }
}

/// Famille, modèle et révision du processeur : un invité ne supporte pas d'en
/// changer en route.
fn processor_model() -> u64 {
    #[cfg(target_arch = "x86_64")]
    return std::arch::x86_64::__cpuid(1).eax.into();
    #[cfg(not(target_arch = "x86_64"))]
    return 0;
}

fn run_vcpu(
    vcpu: &mut dyn Vcpu,
    system: &SystemBus,
    power: &PowerControl,
    stop: &AtomicBool,
) -> Result<StopReason, Error> {
    let mut priority = Priority::Normal;
    while !stop.load(Ordering::Acquire) {
        // Windows remplit le tampon du son 10 ms à l'avance, pas plus : sur un PC
        // occupé, le son se hache si la VM attend son tour derrière le reste.
        let wanted = if system.playing.load(Ordering::Relaxed) {
            Priority::Raised
        } else {
            Priority::Normal
        };
        if wanted != priority {
            priority = wanted;
            priority.apply();
        }
        match vcpu.run(system)? {
            // Une annulation isolée ne compte que si `stop` est levé.
            VcpuExit::Handled | VcpuExit::Canceled => {}
            VcpuExit::Halted => return Ok(StopReason::Halted),
            VcpuExit::Shutdown => return Ok(StopReason::Crashed),
        }
        if let Some(event) = power.event() {
            return Ok(event.into());
        }
    }
    Ok(StopReason::Stopped)
}

impl From<PowerEvent> for StopReason {
    fn from(event: PowerEvent) -> Self {
        match event {
            PowerEvent::PowerOff => Self::PoweredOff,
            PowerEvent::Reset => Self::Rebooting,
        }
    }
}

/// Lève un drapeau en fin de portée, quelle que soit la sortie.
struct RaiseOnDrop<'a>(&'a AtomicBool);

impl Drop for RaiseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Arrête tous les vCPU en fin de portée, même si le thread panique.
struct StopOnDrop<'a>(&'a MachineControl);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

/// Télécommande d'une machine, utilisable depuis n'importe quel thread.
#[derive(Clone)]
pub struct MachineControl {
    stop: Arc<AtomicBool>,
    /// Présent si l'arrêt demandé est une mise en pause.
    draft: Arc<Mutex<Option<Draft>>>,
    is_accelerated: bool,
    usb: Option<UsbPorts>,
    memory_len: u64,
    finished: Arc<AtomicBool>,
    handles: Arc<[Arc<dyn VcpuHandle>]>,
    serial: Arc<Mutex<SerialPort>>,
    disks: Arc<[Arc<Traffic>]>,
    network: Arc<Traffic>,
}

/// Ce qu'une machine a consommé depuis son démarrage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Temps d'exécution cumulé de tous ses processeurs.
    pub cpu: Duration,
    /// Octets.
    pub disk_read: u64,
    pub disk_written: u64,
    pub net_received: u64,
    pub net_sent: u64,
}

impl MachineControl {
    /// Demande l'arrêt immédiat, sans attendre ni prévenir l'invité. Sans effet
    /// sur une machine déjà terminée.
    pub fn stop(&self) -> Result<(), Error> {
        self.stop.store(true, Ordering::Release);
        // Un échec n'empêche pas d'interrompre les vCPU suivants.
        let mut result = Ok(());
        for vcpu in self.handles.iter() {
            result = result.and(vcpu.cancel());
        }
        match result {
            // Les vCPU n'existent plus : il n'y a rien à interrompre.
            Err(_) if self.finished.load(Ordering::Acquire) => Ok(()),
            result => Ok(result?),
        }
    }

    /// Met la machine en pause dans un fichier, d'où [`Machine::resume`] la
    /// reprendra. N'attend pas ; [`RunningMachine::join`] donne le résultat.
    ///
    /// Si la place manque sur le disque, l'invité continue comme si de rien
    /// n'était. Seule une machine dotée d'interruptions, et sans accélération 3D,
    /// sait se mettre en pause.
    pub fn pause(&self, path: PathBuf) -> Result<(), Error> {
        if self.is_accelerated {
            return Err(Error::AcceleratedPause);
        }
        // La retirer d'office pourrait perdre ce que la VM n'y a pas encore écrit.
        if self.usb.as_ref().is_some_and(UsbPorts::is_used) {
            return Err(Error::UsbPause);
        }
        let mut draft = self.draft.lock().unwrap();
        if draft.is_some() || self.finished.load(Ordering::Acquire) {
            return Ok(());
        }
        *draft = Some(Draft::new(path, self.memory_len).map_err(Error::Pause)?);
        drop(draft);
        self.stop()
    }

    /// Échoue une fois la machine terminée.
    pub fn usage(&self) -> Result<Usage, Error> {
        let mut cpu = Duration::ZERO;
        for vcpu in self.handles.iter() {
            cpu += vcpu.runtime()?;
        }
        Ok(Usage {
            cpu,
            disk_read: self.disks.iter().map(|disk| disk.received()).sum(),
            disk_written: self.disks.iter().map(|disk| disk.sent()).sum(),
            net_received: self.network.received(),
            net_sent: self.network.sent(),
        })
    }

    /// Envoie une saisie sur COM1.
    pub fn send_serial(&self, input: &[u8]) {
        self.serial.lock().unwrap().send(input);
    }
}

/// Machine en cours d'exécution ; la détruire arrête l'invité.
pub struct RunningMachine {
    control: MachineControl,
    thread: Option<JoinHandle<Result<StopReason, Error>>>,
}

impl RunningMachine {
    pub fn control(&self) -> &MachineControl {
        &self.control
    }

    /// Demande l'arrêt sans attendre ; [`Self::join`] donne le résultat.
    pub fn stop(&self) -> Result<(), Error> {
        self.control.stop()
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn join(mut self) -> Result<StopReason, Error> {
        let thread = self.thread.take().expect("`join` consomme la machine");
        thread.join().map_err(|_| Error::VcpuPanicked)?
    }
}

impl Drop for RunningMachine {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            // Si l'annulation échoue, attendre bloquerait indéfiniment.
            if self.stop().is_ok() {
                let _ = thread.join();
            }
        }
    }
}

/// Rend `memory` accessible à l'invité.
fn map_memory(vm: &dyn Vm, memory: &GuestMemoryMmap) -> Result<(), Error> {
    for region in memory.iter() {
        // SAFETY: garanti par `guest_ram`.
        unsafe { vm.map_ram(guest_ram(region))? };
    }
    Ok(())
}

/// Décrit une allocation alignée sur une page, longue de `len` octets, que `owner`
/// garde en vie.
fn guest_ram(region: &GuestRegionMmap) -> GuestRam {
    let mapping = region.get_mmap();
    GuestRam {
        guest_addr: region.start_addr().0,
        host_addr: mapping.as_ptr(),
        len: region.len(),
        owner: mapping,
    }
}

/// Aiguille les accès de l'invité vers la RAM ou les périphériques.
struct SystemBus {
    memory: GuestMemoryMmap,
    ports: Bus,
    mmio: Bus,
    ioapic: Option<Arc<IoApic>>,
    /// Vrai tant que l'invité joue un son.
    playing: Arc<AtomicBool>,
    cpus: u32,
    clocks: Option<ClockFrequencies>,
    /// Matériel de [`Machine::new_windows_pc`].
    windows: bool,
}

impl ExitHandler for SystemBus {
    fn pio_read(&self, port: u16, data: &mut [u8]) {
        self.ports.read(port.into(), data);
    }

    fn pio_write(&self, port: u16, data: &[u8]) {
        self.ports.write(port.into(), data);
    }

    fn mem_read(&self, addr: u64, data: &mut [u8]) {
        let ram = GuestAddress(addr);
        if self.memory.read_slice(data, ram).is_err() {
            self.mmio.read(addr, data);
        }
    }

    fn mem_write(&self, addr: u64, data: &[u8]) {
        let ram = GuestAddress(addr);
        if self.memory.write_slice(data, ram).is_err() {
            self.mmio.write(addr, data);
        }
    }

    fn end_of_interrupt(&self, vector: u8) {
        if let Some(ioapic) = &self.ioapic {
            ioapic.end_of_interrupt(vector);
        }
    }

    fn cpuid(&self, cpu: u32, leaf: u32, subleaf: u32, result: &mut CpuidResult) {
        topology::describe(cpu, self.cpus, leaf, subleaf, result);
        if let Some(clocks) = &self.clocks {
            match leaf {
                CPUID_POWER => result.eax |= CPUID_ALWAYS_RUNNING_APIC_TIMER,
                CPUID_TSC_CLOCK => *result = tsc_clock(clocks),
                _ => {}
            }
        }
        match leaf {
            CPUID_FEATURES => result.ecx |= CPUID_HYPERVISOR_PRESENT,
            // L'hyperviseur décrit lui-même les fonctions qu'il offre.
            CPUID_HYPERVISOR_BASE..=CPUID_HYPERVISOR_LAST if self.windows => {}
            CPUID_HYPERVISOR_BASE => {
                let word = |i: usize| {
                    let bytes = HYPERVISOR_SIGNATURE[i * 4..][..4].try_into();
                    u32::from_le_bytes(bytes.expect("tranche de 4 octets"))
                };
                *result = CpuidResult {
                    eax: CPUID_HYPERVISOR_BASE,
                    ebx: word(0),
                    ecx: word(1),
                    edx: word(2),
                };
            }
            // Masque les fonctions Hyper-V que ce VMM n'implémente pas.
            CPUID_HYPERVISOR_NEXT..=CPUID_HYPERVISOR_LAST => *result = CpuidResult::default(),
            _ => {}
        }
    }
}

/// Annonce la fréquence de l'APIC comme « cristal », et le TSC en multiple.
///
/// Sans PIT ni autre horloge à comparer, l'invité ne peut pas mesurer ces
/// fréquences : Linux les déduit toutes deux de cette fonction.
fn tsc_clock(clocks: &ClockFrequencies) -> CpuidResult {
    // Assez petit pour que Linux calcule `kHz * numérateur` sur 32 bits.
    const DENOMINATOR: u64 = 500;
    CpuidResult {
        eax: DENOMINATOR as u32,
        ebx: (clocks.tsc_hz * DENOMINATOR / clocks.apic_hz.max(1)) as u32,
        ecx: clocks.apic_hz as u32,
        edx: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_recovers_both_frequencies() {
        let clock = tsc_clock(&ClockFrequencies {
            tsc_hz: 3_302_400_000,
            apic_hz: 200_000_000,
        });
        let crystal_khz = clock.ecx / 1000;
        assert_eq!(crystal_khz, 200_000);
        // Même calcul, sur 32 bits, que `native_calibrate_tsc`.
        let tsc_khz = crystal_khz.checked_mul(clock.ebx).unwrap() / clock.eax;
        assert_eq!(tsc_khz, 3_302_400);
    }
}
