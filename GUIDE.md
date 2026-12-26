# Guide détaillé de Kernos

Ce guide complète le [README](README.md) : chaque fonction en détail, l'utilisation en ligne de
commande et le fonctionnement interne. Pour simplement installer Kernos et créer une première
machine virtuelle, le README suffit.

**Utiliser** :
[Interface](#interface-graphique) ·
[Suivi](#suivi) ·
[Réseaux](#réseaux) ·
[Labo réseau](#labo-réseau) ·
[Instantanés](#instantanés) ·
[Dossier partagé](#dossier-partagé) ·
[Windows](#windows) ·
[Installateur](#installateur)

**Développer** :
[Ce que Kernos émule](#ce-que-kernos-émule) ·
[Organisation du code](#organisation) ·
[Prérequis](#prérequis) ·
[Ligne de commande](#sans-interface-graphique) ·
[ISO par UEFI](#démarrer-une-iso-par-uefi) ·
[Commandes et tests](#commandes)

Quelques mots employés ici : l'**hôte** est votre PC, l'**invité** est le système installé dans la
machine virtuelle (VM), et une **image ISO** est le fichier d'installation d'un système.
## Ce que Kernos émule

L'interface graphique crée, règle et lance des VM, plusieurs à la fois : Alpine Linux,
installé automatiquement et utilisé dans une console, ou un autre système, Linux ou Windows,
depuis une image ISO, avec son écran. La machine émulée a un bus PCI, des disques, des cartes
réseau, un IOAPIC, une horloge CMOS et l'arrêt ACPI. En démarrage UEFI, elle peut aussi
avoir un écran, un clavier et une souris. Elle a de 1 à 16 processeurs, sans son ni
accélération 3D.

Ces périphériques sont VirtIO pour Linux. Windows reçoit du matériel dont il a déjà les
pilotes : voir [Windows](#windows).

Une VM démarre de deux façons :

- **Noyau direct** (Alpine dans l'interface, `--kernel`) : Kernos charge lui-même le noyau et
  l'initramfs, qui restent sur l'hôte. Avec `--kernel-iso`, il les lit dans une ISO sans les
  en extraire : c'est le cas d'Alpine. Une mise à jour du noyau faite dans la VM n'a pas
  d'effet.
- **UEFI** (ISO dans l'interface, `--firmware`) : un firmware démarre l'ISO ou le
  disque, comme sur un PC. Voir [Démarrer une ISO par UEFI](#démarrer-une-iso-par-uefi).

Les disques sont des images brutes, dont le fichier ne grossit qu'au fil des écritures. Avec un
instantané, le disque devient une couche qui ne contient que les changements.

Une VM peut avoir jusqu'à 4 cartes réseau, et être reliée à d'autres : voir
[Réseaux](#réseaux). L'accès à Internet (`--net`) passe par un NAT logiciel, sans pilote ni droits administrateur : les
connexions TCP et UDP de l'invité ressortent par des sockets ordinaires de l'hôte.

- Seul derrière son NAT, l'invité reçoit 10.0.2.15 par DHCP ; la passerelle est 10.0.2.2 et
  le DNS 10.0.2.3.
- Il atteint Internet et le réseau local de l'hôte, mais pas ce que l'hôte réserve à
  127.0.0.1. Rien ne peut se connecter à lui depuis l'extérieur, sauf par un port
  redirigé.
- IPv4 seulement. `ping` ne fonctionne que vers la passerelle et le DNS. Les datagrammes
  UDP de plus de 1472 octets sont perdus.

Seul Windows x86_64 (WHP) est pris en charge. WHP n'accepte qu'une VM par processus :
l'interface relance donc son propre exécutable pour chaque VM. L'invité apprend la
fréquence de ses horloges par `CPUID` 0x15, que Linux ne lit que sur processeur Intel :
un hôte AMD demandera une autre méthode (PIT émulé, par exemple).

Les processeurs d'une VM forment une seule puce, avec un cœur par processeur. L'interface en propose
au plus autant que l'hôte a de processeurs logiques ; en donner davantage (`--cpus`)
fonctionne, sans accélérer la VM.

## Organisation

| Crate | Rôle |
|---|---|
| `vmm-hypervisor` | Traits `Hypervisor`, `Vm`, `Vcpu` et backend WHP |
| `vmm-devices` | Périphériques émulés (PCI, VirtIO, dossier partagé, SATA et DVD, USB, réseau Intel, écran, UART 16550, IOAPIC, horloge, arrêt) |
| `vmm-net` | Commutateur entre VM, et NAT logiciel : DHCP, relais DNS, UDP, TCP et redirection de ports |
| `vmm-smb` | Serveur de fichiers SMB 2.1, qui présente le dossier partagé aux VM Windows |
| `vmm-lab` | Labo réseau : simulation de PC, serveurs, switchs et routeurs, avec leur console, et passage des trames des VM |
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
- Un clic dans l'écran donne le clavier à la VM, un clic en dehors le rend. Alt+F4 ferme
  la fenêtre, et les raccourcis que Windows se réserve, comme Alt+Tab, n'atteignent pas la VM.
- La résolution se choisit dans « Configuration » : 1280 × 720, 1600 × 900 ou 1920 × 1080.

Pour toutes les VM :

- Chaque VM démarrée s'ouvre dans sa propre fenêtre. La fenêtre principale garde la liste,
  un aperçu en direct et les détails.
- Fermer la fenêtre d'une VM en marche propose de la laisser tourner ou de forcer son arrêt.
  « Afficher », ou un clic sur l'aperçu, rouvre la fenêtre.
- La mémoire et le nombre de processeurs se règlent à la création, puis dans
  « Configuration », VM éteinte.
- Chaque VM a son dossier dans `images\vms`, ou `Kernos\vms` dans le dossier personnel si
  Kernos a été installé, avec ses réglages (`vm.toml`) et son disque.
  La VM de `start-alpine.ps1` rejoint la bibliothèque sans que son disque soit déplacé.
- « Instantanés » garde l'état du disque d'une VM éteinte, pour y revenir plus tard : voir
  [Instantanés](#instantanés).
- Des VM peuvent être reliées entre elles : voir [Réseaux](#réseaux).
- Un dossier du PC peut être partagé avec une VM, Linux ou Windows : voir
  [Dossier partagé](#dossier-partagé).
- « Forcer l'arrêt » équivaut à débrancher un PC. Fermer la fenêtre
  principale quitte Kernos et arrête aussi les VM, après confirmation.
- Les onglets d'une VM montrent ses détails, ses instantanés, ce qu'elle utilise et son journal :
  voir [Suivi](#suivi).
- La barre latérale mène aux composants nécessaires, au réseau, au [labo réseau](#labo-réseau), aux
  disques, à l'utilisation du PC et au dépôt GitHub.
- « Importer » copie une VM venue d'un autre dossier ou d'un autre PC : choisir son
  `vm.toml`, en gardant tout son dossier à côté. La copie a l'état actuel du disque, sans les
  instantanés.
- La console affiche 80 × 24 caractères, sans souris ni redimensionnement.

### Suivi

- **Ressources** : les deux dernières minutes d'une VM en marche, mesurées chaque seconde. Survoler
  une courbe donne ses valeurs. Le processeur est la part de ceux accordés à la VM ; les disques
  comprennent l'ISO, mais pas le dossier partagé.
- La mémoire affichée est celle que la VM occupe sur le PC, pas celle que son système utilise :
  Kernos ne voit pas à l'intérieur. Une VM garde la mémoire déjà utilisée jusqu'à son arrêt.
- **Journal** : démarrages avec leurs réglages, arrêts, instantanés et erreurs. Il est dans
  `journal.txt`, à côté de `vm.toml`, et garde environ 2000 lignes. Les journaux du système
  installé restent dans la VM.
- **Utilisation du PC**, dans la barre latérale : processeur, mémoire et place du disque du PC
  entier, puis la part de chaque VM en marche.

### Réseaux

La page « Réseau » crée des réseaux auxquels brancher les VM. Dans chacun, au choix :

- **Accès à Internet et au réseau local** : les VM le partagent, par NAT. Sans lui, elles ne
  voient que les autres VM du réseau.
- **DHCP** : les VM reçoivent leur adresse, et gardent la même. Sans lui, la régler dans chaque VM.
- **Ports redirigés** : un port de ce PC mène à une VM. `ssh -p 2222 root@127.0.0.1` atteint par
  exemple le port 22 de la VM. Le port n'est ouvert qu'aux programmes de ce PC, sauf si l'on
  coche « Ouvert aux autres appareils du réseau local » ; le pare-feu de Windows peut alors
  demander une autorisation.

Une VM a jusqu'à 4 cartes, réglées dans « Configuration » ou sur cette page, VM éteinte. Un serveur
peut ainsi être sur un réseau interne et, par une seconde carte, sur Internet. Une carte
« Internet (NAT) » laisse la VM seule, comme avant, et peut aussi avoir des ports redirigés.

- Kernos se réserve la deuxième adresse d'un réseau (passerelle et DHCP) et la troisième (DNS) :
  10.10.1.2 et 10.10.1.3 dans 10.10.1.0/24.
- L'adresse affichée à côté d'une VM est celle donnée par le DHCP. Kernos ne voit pas celle que l'on
  règle à la main dans la VM.
- Pour qu'une VM soit elle-même le serveur DHCP d'un réseau, y désactiver celui de Kernos.
- Alpine installé par Kernos configure ses cartes en DHCP. Dans un autre système, une carte
  ajoutée après l'installation peut être à configurer.
- Un réseau ne se modifie que si toutes ses VM sont éteintes. Importer une VM débranche ses cartes
  des réseaux et retire ses redirections.
- Le PC n'a pas de carte sur ces réseaux, ce qui demanderait un pilote : il n'atteint les VM que par
  les ports redirigés.

### Labo réseau

Un plan où poser des PC, des serveurs, des switchs et des routeurs, les relier et tester un ping, pour apprendre
ou préparer un réseau. Ces appareils sont simulés, mais de vraies VM peuvent s'y brancher.

- Les réglages se font dans le volet de droite ou dans la console de l'appareil. Celle des switchs et
  des routeurs reprend les commandes courantes de Cisco, qu'on peut abréger : « ? » liste celles
  du mode en cours, Tab complète un mot.
- **PC** : adresse réglée à la main ou donnée par DHCP, passerelle, DNS, `ping`, `tracert`,
  `ipconfig`, `nslookup`, `curl`, `arp -a`.
- **Serveur** : une page web, des noms (DNS) et des plages d'adresses (DHCP), y compris pour les
  autres réseaux du plan.
- **Switch** : 8 ports, VLAN, trunks et table des adresses MAC. Une boucle entre switchs est coupée,
  comme avec STP.
- **Routeur** : 4 interfaces, éteintes au départ, sous-interfaces pour plusieurs VLAN sur un câble et
  routes statiques. Il donne aussi des adresses par DHCP, transmet les demandes à un autre serveur
  (`ip helper-address`, par la console) et filtre les paquets avec des listes (ACL).
- **VM** : l'une des VM de Kernos, à choisir dans le volet. Éteinte, elle reçoit une carte réseau
  reliée au labo, en plus des siennes (quatre au maximum). En marche, elle échange avec les
  appareils simulés et les autres VM du plan, qu'il soit affiché ou non.
- L'outil « Ping » montre le trajet des trames. En cas d'échec, il dit quel appareil a arrêté le
  paquet et pourquoi.
- Les labos sont enregistrés à chaque changement, un fichier chacun, dans le dossier `labos`.

Bloquer les pings vers un serveur en laissant passer le reste, par la console d'un routeur (le volet
le fait aussi) :

```text
enable
configure terminal
access-list 100 deny icmp any host 192.168.2.5 echo
access-list 100 permit ip any any
interface g0/0
ip access-group 100 in
```

La première règle qui convient décide, et ce qu'aucune n'autorise est bloqué. `show access-lists`
compte les paquets de chaque règle.

L'adresse d'une VM se règle dans son système : le plan l'affiche dès qu'elle communique. Sous Alpine,
la carte 2 s'appelle `eth1`. Avec un serveur DHCP sur le plan :

```sh
ip link set eth1 up
udhcpc -i eth1
```

Si la VM a aussi une carte vers Internet, laisser vide la passerelle de la plage DHCP : elle pourrait
remplacer celle d'Internet. Sans DHCP :

```sh
ip link set eth1 up
ip addr add 192.168.1.20/24 dev eth1
```

Ce réglage-là se perd au redémarrage ; `/etc/network/interfaces` le garde. Pour une VM Windows, le
volet donne les commandes PowerShell, et l'adresse est gardée. Son pare-feu bloque les pings qui
arrivent ; pour les autoriser :

```powershell
netsh advfirewall firewall add rule name=ping dir=in action=allow protocol=icmpv4:8,any
```

Pour joindre un réseau derrière un routeur du plan, ajouter une route vers lui dans la VM. Un ping
depuis une VM se lance dans sa fenêtre.

Le temps n'est pas simulé : ni durée de trajet, ni perte due à la charge. Les switchs n'ont pas
d'adresse IP, et il n'y a ni routage dynamique, ni traduction d'adresses, ni IPv6. Les adresses
données par DHCP n'expirent pas. Ce n'est pas l'IOS de Cisco : une commande absente de l'aide
n'existe pas.

### Instantanés

Avant une manipulation risquée, éteindre la VM et créer un instantané. Y revenir remet le disque
dans cet état ; ce qui a changé depuis est perdu, sauf ce que garde un autre instantané.

- Un instantané ne copie rien : le disque est figé, et les changements vont dans un nouveau
  fichier, qui grossit avec eux. Il n'y a rien à installer dans la VM.
- Seul le disque est gardé : ni la mémoire d'une VM en marche, ni ses réglages, ni l'ISO insérée.
- Supprimer un instantané ne change ni l'état actuel, ni les autres instantanés. Sa place est
  libérée en arrière-plan, sauf si plusieurs états en dépendent encore. S'il y a beaucoup de
  changements à fusionner, il faut de la place libre pour en écrire une seconde copie.
- Ne pas modifier, déplacer ni démarrer à part les fichiers `.instantane` : le disque en dépend.
- Le dossier des VM doit être sur un volume NTFS.
- Un instantané n'est pas une sauvegarde : il disparaît avec la VM ou le PC.

### Dossier partagé

Une VM peut lire et modifier un dossier du PC, choisi dans « Configuration », VM éteinte.
« Lecture seule » lui interdit d'y changer quoi que ce soit. Dans la VM :

- **Alpine installé par Kernos** : le dossier est dans `/mnt/partage` dès le démarrage. Si la VM
  a été installée avant cette fonction, utiliser la commande ci-dessous.
- **Autre Linux** : `mount -t virtiofs partage /mnt`, en administrateur. Pour le retrouver à chaque
  démarrage, ajouter `partage /mnt virtiofs nofail 0 0` à `/etc/fstab`. Il faut un noyau 5.4 ou
  plus récent, avec le pilote `virtiofs`.
- **Windows** : ouvrir `\\10.0.2.2\partage` dans l'Explorateur. Le nom d'utilisateur et le mot de
  passe sont `kernos` ; cocher « Mémoriser » pour qu'il ne les redemande plus. Il n'y a
  rien à installer, mais la VM doit avoir une carte réseau « Internet (NAT) ». Pour en faire le
  lecteur Z:, qui revient à chaque démarrage, taper dans un terminal
  `cmdkey /add:10.0.2.2 /user:kernos /pass:kernos`, puis
  `net use Z: \\10.0.2.2\partage /persistent:yes`.

La VM n'atteint que ce dossier, et tous ses utilisateurs y ont les mêmes droits. Les liens et les
raccourcis de dossier (jonctions) qu'il contient lui sont cachés, car ils peuvent mener ailleurs.
Un dossier qui contient Kernos ne se partage qu'en lecture seule.

- Un changement fait sur le PC apparaît dans la VM en une seconde environ, mais sans la prévenir :
  un programme qui surveille le dossier ne le verra pas. Dans l'Explorateur, actualiser avec F5.
- Windows passe par un petit serveur de fichiers (SMB 2.1) contenu dans le processus de la VM. Elle
  seule l'atteint : le mot de passe, connu de tous, ne sert qu'à satisfaire Windows, qui refuse les
  partages sans compte. Les droits NTFS du PC n'y sont pas visibles.
- Avec Windows, des milliers de petits fichiers prennent du temps : environ 15 ms chacun.
- Windows ne connaît ni les droits ni les propriétaires de Linux : `chmod` et `chown` sont sans effet.
  Les liens sont refusés, comme les noms interdits par Windows (`a:b`, `NUL`) et deux noms qui
  ne diffèrent que par les majuscules.
- Un fichier supprimé dans la VM ne passe pas par la corbeille, et les instantanés ne gardent
  pas ce dossier.
- Importer une VM retire son partage.

En ligne de commande : `--share C:\chemin\du\dossier`, et `--share-read-only` en plus pour la
lecture seule.

## Installateur

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Compile Kernos et crée `dist\Kernos-0.4.1.msi` (5 Mo), avec les seuls outils de Windows. Sur le PC
où on l'ouvre, ni Rust ni le code source ne sont nécessaires.

- Il installe Kernos dans `Program Files`, avec un raccourci dans le menu Démarrer et, au choix,
  sur le Bureau. Il faut les droits administrateur.
- Si la « Plateforme de l'hyperviseur Windows » n'est pas activée, il propose de le faire. Il faut
  ensuite redémarrer le PC.
- Les VM, Alpine et le firmware vont dans le dossier `Kernos` du dossier personnel. La mise à jour
  et la désinstallation n'y touchent pas.
- Une nouvelle version s'installe par-dessus l'ancienne. Changer `version` dans `Cargo.toml` avant
  de la publier.
- Le dossier d'installation se choisit dans la première fenêtre. Le déplacer ensuite à la main casse
  les raccourcis et la désinstallation : relancer plutôt l'installateur.
- Les VM créées depuis le dossier du projet n'y apparaissent pas : les reprendre avec « Importer ».
- L'installateur n'est pas signé : Windows affiche « Éditeur inconnu » et peut demander une
  confirmation.
- `msiexec /i Kernos-0.4.1.msi /qn`, dans un terminal administrateur, installe sans fenêtre ;
  `ENABLEHYPERV=1` active aussi l'hyperviseur, et peut alors redémarrer le PC.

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
l'image est Microsoft), propose 4 Gio de mémoire, 2 processeurs et 64 Gio de disque, et change le matériel de
la VM. Si l'ISO n'est pas reconnue, cocher « C'est une version de Windows ». Ce choix est
définitif : un Windows installé ne supporterait pas de changer de matériel.

En ligne de commande, c'est l'option `--windows` :

```powershell
cargo run --release -p vmm-cli -- create-disk images\windows.img --size 65536
cargo run --release -p vmm-cli -- boot --windows --display --firmware images\firmware\CLOUDHV.fd --net --cpus 2 --memory 4096 --disk images\windows.img --read-only-disk C:\chemin\vers\windows.iso
```

| Élément | Matériel émulé |
|---|---|
| Disque et DVD | Contrôleur SATA (AHCI) |
| Clavier et souris | USB, sur un contrôleur xHCI |
| Cartes réseau | Intel 82574L |
| Horloges | Celles de Hyper-V, fournies par l'hyperviseur de l'hôte |

- Pour ouvrir la session, le bouton « Ctrl+Alt+Suppr » de sa fenêtre envoie cette combinaison à la VM :
  Windows la garde pour le PC. En ligne de commande, c'est Ctrl+Alt+Fin.
- Kernos répond lui-même à « appuyez sur une touche pour démarrer du DVD ».
- Testé avec Windows Server 2016 seulement, de l'installation au bureau. Windows 10 a le même noyau et les mêmes pilotes,
  mais n'a pas été essayé. Windows 11 exige un TPM et Secure Boot, que Kernos ne fournit
  pas.
- Windows Server 2016 a été installé et utilisé avec 4 processeurs ; avec 2 et 8, seul son
  installateur a été essayé. Windows les utilise tous, sans lister les processeurs parmi
  ses périphériques.
- Essayé aussi sur le labo réseau : pings dans les deux sens, à travers un switch et un routeur
  simulés.
- Après un arrêt forcé pendant son démarrage, Windows ouvre son écran de réparation, au bout de 30 à
  40 secondes : choisir « Continuer ».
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
cargo test -p vmm-smb --test windows -- --ignored      # dossier partagé, par le client du PC (Windows 11 24H2)
cargo test -p vmm-cli --test alpine -- --ignored       # démarre et installe Alpine (exige Internet et les deux scripts fetch)
```
