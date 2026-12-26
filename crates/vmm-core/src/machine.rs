//! Assemblage d'une machine et exécution de ses vCPU, chacun dans son thread.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use vm_memory::{Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap, GuestMemoryRegion};
use vmm_devices::{
    Block, DiskImage, Fs, Input, IntelNet, IoApic, IrqLine, KeyboardReset, Metered, Net, PciBus,
    PciConfigPorts, PciDevice, PciWindow, PmTimer, PowerControl, PowerEvent, Rtc, Sata, SataDrive,
    SerialPort, SharedFolder, Traffic, Usb, VirtioDevice, VirtioPci,
};
use vmm_hypervisor::{
    ClockFrequencies, CpuidResult, ExitHandler, GuestRam, Hypervisor, Vcpu, VcpuExit, VcpuHandle,
    Vm, VmConfig,
};
use vmm_net::{Mac, NetBackend};

use crate::bus::{Bus, BusError};
use crate::demo::{self, Demo, HYPERVISOR_SIGNATURE};
use crate::display::{Display, Framebuffer};
use crate::{acpi, boot, firmware, linux, memory, topology};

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
    Network(#[source] io::Error),
    #[error("création d'un thread de la VM impossible : {0}")]
    Thread(#[from] io::Error),
    #[error("le thread d'un vCPU s'est arrêté brutalement")]
    VcpuPanicked,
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
        let mut irq = None;
        let mut pci = None;
        if clocks.is_some() {
            let ioapic = Arc::new(IoApic::new(vm.interrupt_controller()));
            mmio.insert(IoApic::BASE.into(), IoApic::LEN, Box::new(ioapic.clone()))?;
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
            irq = Some(IrqLine {
                ioapic,
                pin: acpi::COM1_IRQ.into(),
            });
        }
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

    /// Partage un dossier de l'hôte, que l'invité monte avec
    /// `mount -t virtiofs partage /mnt`. La machine doit venir de [`Self::new_pc`].
    pub fn attach_share(&mut self, folder: SharedFolder) -> Result<(), Error> {
        self.attach(Fs::new(folder))
    }

    /// Branche un écran, un clavier et un pointeur. La machine doit venir de
    /// [`Self::new_pc`] ; seul un firmware UEFI sait allumer l'écran.
    pub fn attach_display(&mut self, width: u32, height: u32) -> Result<Display, Error> {
        let bus = self.pci.clone().ok_or(Error::NoPciSlot)?;
        let framebuffer = Framebuffer::new(width, height)?;
        map_memory(self.vm.as_ref(), &framebuffer.memory)?;
        let address = memory::FRAMEBUFFER_START as u32;
        let card = vmm_devices::Display::new(address, width, height);
        if !bus.lock().unwrap().add(Box::new(card), 0) {
            return Err(Error::NoPciSlot);
        }
        let (keyboard, pointer) = if self.system.windows {
            let controller = self.vm.interrupt_controller();
            let (usb, keyboard, pointer) = Usb::new(&self.system.memory, controller);
            self.plug(Box::new(usb), Usb::BAR_SIZE)?;
            (keyboard, pointer)
        } else {
            let (device, keyboard) = Input::keyboard();
            self.attach(device)?;
            let (device, pointer) = Input::pointer();
            self.attach(device)?;
            (keyboard, pointer)
        };
        Ok(Display {
            framebuffer,
            keyboard,
            pointer,
        })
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
        let entry = linux::load(memory, self.cpus(), boot)?;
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
        let entry = firmware::load(&self.system.memory, self.cpus(), image)?;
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

    fn cpus(&self) -> u32 {
        self.vcpus.len() as u32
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

    /// Exécute le premier vCPU ici et les autres dans leur propre thread. Le
    /// premier qui s'arrête donne la raison, et arrête tous les autres.
    fn run(self, control: &MachineControl) -> Result<StopReason, Error> {
        let Self {
            mut vcpus,
            vm: _vm,
            system,
            power,
            pci: _,
            next_bar: _,
            serial: _,
            disks: _,
            network: _,
        } = self;
        // Déclaré après les vCPU, donc levé avant leur destruction.
        let _finished = RaiseOnDrop(&control.finished);
        let outcome = OnceLock::new();
        let run = |vcpu: &mut dyn Vcpu| {
            let _others = StopOnDrop(control);
            // Seule la première raison compte : les autres en découlent.
            let _ = outcome.set(run_vcpu(vcpu, &system, &power, &control.stop));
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

fn run_vcpu(
    vcpu: &mut dyn Vcpu,
    system: &SystemBus,
    power: &PowerControl,
    stop: &AtomicBool,
) -> Result<StopReason, Error> {
    while !stop.load(Ordering::Acquire) {
        match vcpu.run(system)? {
            // Une annulation isolée ne compte que si `stop` est levé.
            VcpuExit::Handled | VcpuExit::Canceled => {}
            VcpuExit::Halted => return Ok(StopReason::Halted),
            VcpuExit::Shutdown => return Ok(StopReason::Crashed),
        }
        match power.event() {
            Some(PowerEvent::PowerOff) => return Ok(StopReason::PoweredOff),
            Some(PowerEvent::Reset) => return Ok(StopReason::Rebooting),
            None => {}
        }
    }
    Ok(StopReason::Stopped)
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
        let mapping = region.get_mmap();
        // SAFETY: `mapping` est une allocation alignée sur une page, longue de
        // `len` octets, et `owner` la garde en vie.
        unsafe {
            vm.map_ram(GuestRam {
                guest_addr: region.start_addr().0,
                host_addr: mapping.as_ptr(),
                len: region.len(),
                owner: mapping,
            })?;
        }
    }
    Ok(())
}

/// Aiguille les accès de l'invité vers la RAM ou les périphériques.
struct SystemBus {
    memory: GuestMemoryMmap,
    ports: Bus,
    mmio: Bus,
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
