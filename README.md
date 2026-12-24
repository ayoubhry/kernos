<p align="center">
  <img src="assets/branding/Logo et Kernos.png" alt="Kernos" width="420" />
</p>

<p align="center">
  <strong>Logiciel de virtualisation de bureau, natif, écrit en Rust.</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Langage-Rust-orange?style=flat-square&logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/Plateforme-Windows%20(WHP)-blue?style=flat-square" alt="Plateforme : Windows" />
  <img src="https://img.shields.io/badge/Licence-MIT-green?style=flat-square" alt="Licence MIT" />
  <img src="https://img.shields.io/badge/Statut-En%20d%C3%A9veloppement-yellow?style=flat-square" alt="En développement" />
</p>

**Kernos** crée et lance des machines virtuelles, comme VirtualBox ou VMware Workstation. Il
s'exécute en espace utilisateur, au-dessus de l'hyperviseur intégré à Windows (Windows
Hypervisor Platform), sans installer de pilote. Linux (KVM) et macOS (Hypervisor.framework)
sont prévus.

<p align="center">
  <img src="assets/screenshots/Windows.png" alt="Windows Server 2016 dans Kernos" width="800" />
</p>

<p align="center">
  <img src="assets/screenshots/Machines.png" alt="Bibliothèque de VM de Kernos" width="800" />
</p>

## Démarrage rapide

```powershell
git clone https://github.com/ayoubhry/kernos.git
cd kernos
cargo run --release -p vmm-gui
```

Voir d'abord les [prérequis](#prérequis).

## État

L'interface graphique crée, règle et lance des VM, plusieurs à la fois : Alpine Linux,
installé automatiquement et utilisé dans une console, ou un autre système, Linux ou Windows,
depuis une image ISO, avec son écran. La machine émulée a un bus PCI, des disques, une carte
réseau, un IOAPIC, une horloge CMOS et l'arrêt ACPI. En démarrage UEFI, elle peut aussi
avoir un écran, un clavier et une souris. Un seul vCPU, ni son ni accélération 3D.

Ces périphériques sont VirtIO pour Linux. Windows reçoit du matériel dont il a déjà les
pilotes : voir [Windows](#windows).

Une VM démarre de deux façons :

- **Noyau direct** (Alpine dans l'interface, `--kernel`) : Kernos charge lui-même le noyau et
  l'initramfs, qui restent sur l'hôte. Une mise à jour du noyau faite dans la VM n'a pas
  d'effet.
- **UEFI** (ISO dans l'interface, `--firmware`) : un firmware démarre l'ISO ou le
  disque, comme sur un PC. Voir [Démarrer une ISO par UEFI](#démarrer-une-iso-par-uefi).

Les disques sont des images brutes, dont le fichier ne grossit qu'au fil des écritures.

Le réseau (`--net`) passe par un NAT logiciel, sans pilote ni droits administrateur : les
connexions TCP et UDP de l'invité ressortent par des sockets ordinaires de l'hôte.

- L'invité reçoit 10.0.2.15 par DHCP ; la passerelle est 10.0.2.2 et le DNS 10.0.2.3.
- Il atteint Internet et le réseau local de l'hôte, mais pas ce que l'hôte réserve à
  127.0.0.1. Rien ne peut se connecter à lui depuis l'extérieur.
- IPv4 seulement. `ping` ne fonctionne que vers la passerelle et le DNS. Les datagrammes
  UDP de plus de 1472 octets sont perdus.

Seul Windows x86_64 (WHP) est pris en charge. WHP n'accepte qu'une VM par processus :
l'interface relance donc son propre exécutable pour chaque VM. L'invité apprend la
fréquence de ses horloges par `CPUID` 0x15, que Linux ne lit que sur processeur Intel :
un hôte AMD demandera une autre méthode (PIT émulé, par exemple).

## Organisation

| Crate | Rôle |
|---|---|
| `vmm-hypervisor` | Traits `Hypervisor`, `Vm`, `Vcpu` et backend WHP |
| `vmm-devices` | Périphériques émulés (PCI, VirtIO, SATA et DVD, USB, réseau Intel, écran, UART 16550, IOAPIC, horloge, arrêt) |
| `vmm-net` | NAT logiciel : DHCP, relais DNS, UDP et TCP |
| `vmm-core` | RAM invité, bus, chargeurs Linux et UEFI, tables ACPI, boucle vCPU |
| `vmm-cli` | Exécutable en ligne de commande, fenêtre de l'écran |
| `vmm-gui` | Interface graphique `egui` : bibliothèque de VM, console, écran, réglages ; logo et icônes dans `assets` |

## Prérequis

- Windows 10 ou 11, 64 bits.
- [Rust](https://rustup.rs/) stable, 1.96 ou plus, et les outils C++ de Visual Studio (Build Tools).
- La fonctionnalité Windows « Plateforme de l'hyperviseur Windows ». Dans un terminal
  administrateur, puis redémarrer le PC :

  ```powershell
  Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
  ```

- L'hyperviseur actif au démarrage. Si `check` le dit arrêté, dans un terminal
  administrateur, puis redémarrer le PC :

  ```powershell
  bcdedit /set hypervisorlaunchtype auto
  ```

## Interface graphique

```powershell
cargo run --release -p vmm-gui
```

« Nouvelle » propose deux façons de créer une VM :

- **Alpine Linux** : téléchargé si besoin (68 Mio), puis installé. L'identifiant est `root`,
  sans mot de passe. `poweroff` éteint la VM et `reboot` la redémarre.
- **Image ISO** : la VM démarre dessus et l'installation se fait à la souris et au clavier,
  dans l'écran affiché par Kernos. Le firmware UEFI (4 Mio) est téléchargé si besoin. Pour
  un Linux 64 bits récent, avec les limites décrites
  [plus bas](#démarrer-une-iso-par-uefi), ou pour [Windows](#windows).

Pour une VM créée depuis une ISO :

- À la fin de l'installation, un Linux demande à redémarrer : choisir « Éjecter l'ISO et
  redémarrer ». Avec Windows, Kernos le fait de lui-même. L'ISO n'est pas copiée ; elle s'éjecte ou se change dans « Configuration ».
- Un clic dans l'écran donne le clavier à la VM, un clic en dehors le rend. Alt+F4 et les
  raccourcis que Windows se réserve, comme Alt+Tab, n'atteignent pas la VM.
- La résolution se choisit dans « Configuration » : 1280 × 720, 1600 × 900 ou 1920 × 1080.

Pour toutes les VM :

- Chaque VM a son dossier dans `images\vms`, avec ses réglages (`vm.toml`) et son disque.
  La VM de `start-alpine.ps1` rejoint la bibliothèque sans que son disque soit déplacé.
- « Forcer l'arrêt » équivaut à débrancher un PC. Fermer Kernos arrête aussi les VM.
- Cliquer sur l'aperçu ouvre la console, ou l'écran. La barre latérale mène aux composants
  nécessaires, au réseau, aux disques et au dépôt GitHub.
- « Importer » copie une VM venue d'un autre dossier ou d'un autre PC : choisir son
  `vm.toml`, dont le disque doit être à côté.
- La console affiche 80 × 24 caractères, sans souris ni redimensionnement.

## Sans interface graphique

```powershell
powershell -ExecutionPolicy Bypass -File scripts\start-alpine.ps1
```

Le premier lancement télécharge Alpine (68 Mio) et l'installe sur `images\alpine\alpine.img`.
L'identifiant est `root`, sans mot de passe. `poweroff` éteint la VM ; Ctrl+] force l'arrêt,
comme une coupure de courant. Pour repartir de zéro, supprimer `alpine.img`.

## Démarrer une ISO par UEFI

```powershell
powershell -ExecutionPolicy Bypass -File scripts\fetch-firmware.ps1
cargo run --release -p vmm-cli -- create-disk images\essai.img
cargo run --release -p vmm-cli -- boot --firmware images\firmware\CLOUDHV.fd --net --memory 1024 --disk images\essai.img --read-only-disk images\alpine\alpine-virt-3.25.1-x86_64.iso
```

Le premier script télécharge le firmware (4 Mio) : EDK2, dans sa variante pour Cloud
Hypervisor, sous licence BSD-2-Clause-Patent. Dans la VM, se connecter en `root` et lancer
`setup-alpine`. L'ISO est le premier disque (`vda`) et la cible le second (`vdb`). Une fois
l'installation finie, relancer la commande sans `--read-only-disk`.

- Le système doit avoir un pilote VirtIO. Pour Windows, ajouter `--windows`.
- Les variables UEFI ne sont pas conservées à l'arrêt. Le firmware trouve quand même le
  système par le chemin standard `EFI\BOOT\BOOTX64.EFI`.
- Pas de Secure Boot ni de TPM. Les firmwares OVMF pour QEMU ne conviennent pas.

### Avec un écran

Ajouter `--display` ouvre une fenêtre avec l'écran de la VM, par exemple pour l'installateur
graphique de Debian (disque de 20 Go : son partitionnement guidé échoue avec 8 Go) :

```powershell
cargo run --release -p vmm-cli -- create-disk images\debian.img --size 20480
cargo run --release -p vmm-cli -- boot --display --firmware images\firmware\CLOUDHV.fd --net --memory 2048 --disk images\debian.img --read-only-disk images\debian\debian-13.8.0-amd64-netinst.iso
```

- La résolution est fixée au démarrage : 1280 × 800, ou par exemple `--display=1920x1080`. La
  fenêtre s'étire sans la changer.
- La VM reçoit la position des touches et applique sa propre disposition : choisir
  « français » dans le système installé. Avant le démarrage du système (menu GRUB), les
  touches passent par le port série.
- Les raccourcis que Windows se réserve, comme Alt+Tab, n'atteignent pas la VM.
- Fermer la fenêtre arrête la VM de force, après confirmation. Un redémarrage demandé par la
  VM ferme aussi la fenêtre : relancer la commande.
- Pas d'accélération 3D, de son ni de presse-papiers partagé.
- L'ISO « virt » d'Alpine n'active pas l'écran toute seule : `modprobe simpledrm` dans sa
  console série.

L'écran est une zone de mémoire fixe, que Linux pilote avec `simpledrm`. Le firmware y accède
grâce à un petit pilote UEFI ([gop.rs](crates/vmm-devices/rom/gop.rs)), compilé avec le projet
et fourni par la carte graphique virtuelle dans son option ROM.

## Windows

Dans l'interface, choisir l'ISO de Windows suffit : Kernos la reconnaît (l'éditeur inscrit dans
l'image est Microsoft), propose 4 Gio de mémoire et 64 Gio de disque, et change le matériel de
la VM. Si l'ISO n'est pas reconnue, cocher « C'est une version de Windows ». Ce choix est
définitif : un Windows installé ne supporterait pas de changer de matériel.

En ligne de commande, c'est l'option `--windows` :

```powershell
cargo run --release -p vmm-cli -- create-disk images\windows.img --size 65536
cargo run --release -p vmm-cli -- boot --windows --display --firmware images\firmware\CLOUDHV.fd --net --memory 4096 --disk images\windows.img --read-only-disk C:\chemin\vers\windows.iso
```

| Élément | Matériel émulé |
|---|---|
| Disque et DVD | Contrôleur SATA (AHCI) |
| Clavier et souris | USB, sur un contrôleur xHCI |
| Réseau | Intel 82574L |
| Horloges | Celles de Hyper-V, fournies par l'hyperviseur de l'hôte |

- Pour ouvrir la session, le bouton « Ctrl+Alt+Suppr » envoie cette combinaison à la VM :
  Windows la garde pour le PC. En ligne de commande, c'est Ctrl+Alt+Fin.
- Kernos répond lui-même à « appuyez sur une touche pour démarrer du DVD ».
- Testé avec Windows Server 2016 seulement, de l'installation au bureau. Windows 10 a le même noyau et les mêmes pilotes,
  mais n'a pas été essayé. Windows 11 exige un TPM, Secure Boot et deux processeurs, que
  Kernos ne fournit pas.
- La résolution de l'écran se choisit dans Kernos, VM éteinte, pas dans Windows. Le
  Gestionnaire de périphériques signale un « Contrôleur vidéo » sans pilote : c'est normal.
- Kernos ne fournit ni licence ni clé de produit.

## Commandes

```powershell
cargo run -p vmm-cli -- check             # l'hyperviseur est-il utilisable ?
cargo run -p vmm-cli -- demo              # « Hello from VM » en 16 bits
cargo run -p vmm-cli -- demo --mode long  # variante 64 bits
cargo run -p vmm-cli -- create-disk disque.img --size 1024   # en Mio
cargo run -p vmm-cli -- boot --help       # noyau, disques, options

cargo test --workspace                                 # sans hyperviseur
cargo test -p vmm-core --test whp -- --ignored         # sur un vrai vCPU
cargo test -p vmm-core --test display -- --ignored     # écran, clavier et souris (Alpine et firmware)
cargo test -p vmm-cli --test alpine -- --ignored       # démarre et installe Alpine (exige Internet et les deux scripts fetch)
```

## Feuille de route

- [x] **Phase 0** : workspace Cargo, identité visuelle et maquette de l'interface
- [x] **Phase 1** : VMM minimal avec WHP, sortie sur le port série
- [x] **Phase 2** : noyau Linux, bus PCI et disques VirtIO
- [x] **Phase 3** : écran, clavier et souris
- [x] **Phase 4** : démarrage UEFI, installation de Linux et de Windows depuis une ISO
- [ ] **Phase 5** : réseau NAT (fait), dossiers partagés, instantanés et installateur signé
- [ ] Plusieurs processeurs, son, accélération 3D, TPM et Secure Boot
- [ ] Hôtes Linux (KVM) et macOS (Hypervisor.framework)

## Contribuer

Les contributions sont les bienvenues : lire [CONTRIBUTING.md](CONTRIBUTING.md) avant d'ouvrir
une Pull Request.

## Licence

Kernos est distribué sous licence MIT : voir [LICENSE](LICENSE). Il ne fournit ni les systèmes
installés dans les VM, ni leurs licences.
