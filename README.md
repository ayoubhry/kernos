<p align="center">
  <img src="assets/screenshots/Logo%20et%20Kernos.png" alt="Kernos" width="420" />
</p>

<p align="center">
  <strong>Logiciel de virtualisation de bureau moderne, natif et performant écrit en Rust.</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Langage-Rust-orange?style=flat-square&logo=rust" alt="Rust" />
  <img src="https://img.shields.io/badge/Plateforme-Windows%20(WHP)%20%7C%20Linux%20(KVM)-blue?style=flat-square" alt="Plateforme" />
  <img src="https://img.shields.io/badge/Licence-MIT-green?style=flat-square" alt="Licence MIT" />
  <img src="https://img.shields.io/badge/Statut-En%20d%C3%A9veloppement-yellow?style=flat-square" alt="En développement" />
</p>

---

## Aperçu

**Kernos** est un hyperviseur de bureau (type VirtualBox / VMware Workstation) conçu autour d'une architecture **VMM en espace utilisateur (User-Space)** moderne. Plutôt que d'installer des pilotes noyau propriétaires invasifs, Kernos s'appuie directement sur les APIs de virtualisation natives du système hôte :

- **Windows** : Windows Hypervisor Platform (WHP)
- **Linux** *(prévu)* : KVM
- **macOS** *(prévu)* : Hypervisor.framework

<p align="center">
  <img src="assets/screenshots/Accueil.png" alt="Interface Kernos" width="800" />
</p>

---

## Architecture du projet

Le dépôt est organisé en un *Workspace Cargo* modulaire qui isole strictement l'interface graphique, la logique métier et les backends d'hyperviseur :

```text
kernos/
├── assets/
│   ├── branding/           # Logos et identité visuelle
│   └── screenshots/        # Captures d'écran de l'application
├── crates/
│   ├── kernos-core/        # Modèles de données (configuration VM, état, sérialisation)
│   ├── kernos-hypervisor/  # Abstraction hyperviseur (trait Hypervisor + backend WHP)
│   ├── kernos-devices/     # Périphériques émulés (UART série, VirtIO-Blk, VirtIO-GPU...)
│   ├── kernos-vmm/         # Orchestrateur VMM (mémoire invitée, boucle vCPU, firmware)
│   └── kernos-ui/          # Interface graphique native (egui / eframe)
└── .github/workflows/      # Intégration continue (CI)
```

---

## Prérequis

- **Rust** (toolchain stable, 1.80+) — [rustup.rs](https://rustup.rs/)
- **Windows 10/11** avec la fonctionnalité **Plateforme d'hyperviseur Windows (WHP)** activée :
  ```powershell
  Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
  ```

---

## Démarrage rapide

```bash
# Cloner le dépôt
git clone https://github.com/ayoubhry/kernos.git
cd kernos

# Compiler tout le workspace
cargo build

# Lancer l'interface graphique Kernos
cargo run -p kernos-ui
```

---

## Feuille de route

- [x] **Phase 0** : Initialisation du workspace Cargo, identité visuelle et maquette UI
- [ ] **Phase 1** : Prototype VMM minimal avec WHP (exécution d'un payload x86_64 et sortie série)
- [ ] **Phase 2** : Chargement d'un noyau Linux + périphériques VirtIO (disque et console)
- [ ] **Phase 3** : Affichage graphique (Framebuffer / VirtIO-GPU) et entrées clavier/souris
- [ ] **Phase 4** : Support UEFI (EDK2/OVMF) et démarrage d'OS invités complets (Linux, Windows)
- [ ] **Phase 5** : Réseau User-Mode (NAT), dossiers partagés, snapshots et installateur signé

---

## Contribuer

Les contributions sont les bienvenues ! Consultez le fichier [CONTRIBUTING.md](CONTRIBUTING.md) avant d'ouvrir une Pull Request.

---

## Licence

Ce projet est distribué sous licence **MIT**. Voir le fichier [LICENSE](LICENSE) pour plus de détails.
