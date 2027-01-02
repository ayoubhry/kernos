# Guide détaillé de Kernos

Ce guide complète le [README](README.md) : chaque fonction en détail, l'utilisation en ligne de
commande et le fonctionnement interne. Pour apprendre à se servir de Kernos, lire plutôt le
[manuel d'utilisation](manuel/Manuel%20Kernos.pdf).

**Utiliser** :
[Interface](#interface-graphique) ·
[Suivi](#suivi) ·
[Réseaux](#réseaux) ·
[Labo réseau](#labo-réseau) ·
[Pause](#pause) ·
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
installé automatiquement et utilisé dans une console, [Android](#android), téléchargé tout
prêt, ou un autre système, Linux ou Windows, depuis une image ISO, avec son écran. La machine émulée a un bus PCI, des disques, des cartes
réseau, un IOAPIC, une horloge CMOS et l'arrêt ACPI. En démarrage UEFI, elle peut aussi
avoir un écran, avec ou sans [accélération 3D](#accélération-3d), un clavier, une souris et une
[carte son](#son). Elle a de 1 à 16 processeurs.

Ces périphériques sont VirtIO pour Linux. Windows reçoit du matériel dont il a déjà les
pilotes : voir [Windows](#windows).

Une VM démarre de deux façons :

- **Noyau direct** (Alpine dans l'interface, `--kernel`) : Kernos charge lui-même le noyau et
  l'initramfs, qui restent sur l'hôte. Avec `--kernel-iso`, il les lit dans une ISO sans les
  en extraire : c'est le cas d'Alpine. Une mise à jour du noyau faite dans la VM n'a pas
  d'effet.
- **UEFI** (ISO dans l'interface, `--uefi`) : un firmware démarre l'ISO ou le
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
| `vmm-clipboard` | Échange du presse-papiers, et le programme `KERNOS.EXE` à lancer dans les VM Windows |
| `vmm-lab` | Labo réseau : simulation de PC, serveurs, switchs et routeurs, avec leur console, et passage des trames des VM |
| `vmm-tpm` | Puce TPM 2.0 : le code C de référence de Microsoft, dans `vendor`, et ce qui le relie à Rust |
| `vmm-core` | RAM invité, bus, chargeurs Linux et UEFI, firmware UEFI et clés du démarrage sécurisé, tables ACPI, boucle vCPU |
| `vmm-cli` | Exécutable en ligne de commande, fenêtre de l'écran |
| `vmm-gui` | Interface graphique `egui` : bibliothèque de VM, console, écran, réglages ; logo et icônes dans `assets`. Les logos des systèmes appartiennent à leurs propriétaires |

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
  dans l'écran affiché par Kernos. Pour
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
- Fermer la fenêtre d'une VM en marche propose de la mettre en pause, de la laisser tourner ou de
  forcer son arrêt.
  « Afficher », ou un clic sur l'aperçu, rouvre la fenêtre.
- La mémoire et le nombre de processeurs se règlent à la création, puis dans
  « Configuration », VM éteinte.
- Chaque VM a son dossier dans `images\vms`, ou `Kernos\vms` dans le dossier personnel si
  Kernos a été installé, avec ses réglages (`vm.toml`) et son disque.
  La VM de `start-alpine.ps1` rejoint la bibliothèque sans que son disque soit déplacé.
- « Instantanés » garde l'état d'une VM, éteinte ou en marche, pour y revenir plus tard : voir
  [Instantanés](#instantanés).
- « Clé USB » prête à une VM une clé branchée au PC : voir [Clés USB](#clés-usb).
- Des VM peuvent être reliées entre elles : voir [Réseaux](#réseaux).
- Un dossier du PC peut être partagé avec une VM, Linux ou Windows : voir
  [Dossier partagé](#dossier-partagé).
- « Mettre en pause » fige une VM en marche, pour la reprendre plus tard : voir [Pause](#pause).
- « Forcer l'arrêt » équivaut à débrancher un PC. Fermer la fenêtre principale quitte Kernos,
  après avoir proposé de mettre les VM en pause ou de forcer leur arrêt.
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
  comme avec STP. Il peut avoir une adresse par VLAN (`interface vlan 1`) et une passerelle
  (`ip default-gateway`), pour répondre aux pings et en lancer.
- **Routeur** : 4 interfaces, éteintes au départ, sous-interfaces pour plusieurs VLAN sur un câble,
  interfaces loopback, routes statiques, routage dynamique (RIP, OSPF, EIGRP) et traduction d'adresses (NAT). Il donne aussi des adresses par DHCP, transmet les demandes à un autre serveur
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

**Routage dynamique.** Dans le volet, cocher « RIP version 2 », « OSPF, zone 0 » ou « EIGRP, système 1 »
sur chaque routeur suffit. Par la console :

```text
router ospf 1
network 10.0.0.0 0.0.0.255 area 0
passive-interface g0/1
default-information originate
```

- RIP : versions 1 et 2, `auto-summary`. OSPF : plusieurs zones, `router-id`, `ip ospf cost`.
  EIGRP : `router eigrp 1`, numéro de système commun, `eigrp router-id`. Les trois :
  `redistribute static` et `redistribute connected`.
- `bandwidth` et `delay`, sur une interface, changent le coût d'OSPF et d'EIGRP.
- `show ip route`, `show ip protocols`, `show ip ospf neighbor` et `show ip eigrp neighbors` montrent
  le résultat. EIGRP n'utilise que la meilleure route, sans partage entre plusieurs.
- Les routes se recalculent aussitôt après un changement : aucun message des protocoles ne circule
  sur le plan, et il n'y a pas de délai de convergence à observer.

**IPv6.** Dans le volet, ouvrir « IPv6 ». Par la console d'un routeur :

```text
ipv6 unicast-routing
interface g0/0
ipv6 address 2001:db8:1::1/64
no shutdown
exit
ipv6 route 2001:db8:2::/64 2001:db8:12::2
```

- Un PC, un serveur ou une vraie VM sur ce câble reçoit alors son adresse tout seul, si le réseau
  est en `/64`. À la main, sur un PC : `ipv6 2001:db8:1::10/64 2001:db8:1::1`.
- `ping` et `tracert` acceptent ces adresses. `show ipv6 interface brief`, `show ipv6 route` et
  `show ipv6 neighbors` montrent l'état d'un routeur.
- Pas encore en IPv6 : le routage dynamique, DHCP, les noms, les pages web, le filtrage (ACL) et
  l'adresse des switchs.

**Traduction d'adresses (NAT).** Dans le volet, choisir le côté de chaque interface, puis « Partager
l'adresse ». Par la console, avec une redirection de port vers un serveur :

```text
interface g0/0
ip nat inside
interface g0/1
ip nat outside
exit
access-list 1 permit 192.168.1.0 0.0.0.255
ip nat inside source list 1 interface g0/1 overload
ip nat inside source static tcp 192.168.1.10 80 203.0.113.1 8080
```

Les adresses fixes (`ip nat inside source static`) et les plages (`ip nat pool`) existent aussi.
`show ip nat translations` montre les traductions en cours.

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

Le temps n'est pas simulé : ni durée de trajet, ni perte due à la charge. Il n'y a pas de BGP. Les
adresses données par DHCP n'expirent pas. Ce n'est pas l'IOS de Cisco : une commande absente de l'aide
n'existe pas.

### Pause

« Mettre en pause » enregistre la mémoire de la VM sur le disque et libère celle du PC. « Reprendre »
la remet exactement où elle en était, programmes ouverts compris, même après avoir quitté Kernos ou
éteint le PC.

- Il faut sur le disque du PC un peu plus de place libre que la mémoire de la VM. Le fichier,
  `pause.etat`, est ensuite plus petit : les pages vides n'y sont pas. S'il n'y a pas la place, la
  VM continue comme si de rien n'était. La reprise supprime ce fichier.
- Pendant la pause, les réglages, les instantanés et l'importation de cette VM sont bloqués. Ne pas
  modifier son disque : la reprise serait refusée, car elle l'abîmerait.
- « Abandonner la pause » revient à débrancher un PC : le disque reste, le travail non enregistré
  est perdu.
- Une VM se reprend sur le même PC, avec la même version de Kernos. Reprendre ou abandonner les
  pauses avant une mise à jour.
- Pour la VM, la pause n'a pas eu lieu : son horloge reste en retard jusqu'à ce que son système la
  remette à l'heure par Internet. Sous Linux, `hwclock -s` le fait tout de suite.
- Les téléchargements et autres connexions ouvertes vers Internet sont coupés ; le réseau
  fonctionne ensuite normalement.
- Une installation en cours d'Alpine par Kernos ne se met pas en pause, ni une VM avec
  l'[accélération 3D](#accélération-3d), ni tant qu'une [clé USB](#clés-usb) y est branchée.
- Essayé avec Alpine Linux, et avec l'environnement d'installation de Windows Server 2016, pas
  avec un Windows installé.

### Instantanés

Avant une manipulation risquée, créer un instantané. Y revenir remet la VM dans cet état ; ce qui a
changé depuis est perdu, sauf ce que garde un autre instantané.

- **VM éteinte** : le disque est figé sans être copié, et les changements vont dans un nouveau
  fichier, qui grossit avec eux. C'est immédiat.
- **VM en marche** : la mémoire est gardée aussi. La VM se fige le temps de l'écrire, puis continue
  seule. Revenir à cet instantané la laisse en pause : « Reprendre » rouvre ses programmes. Il prend
  plus de place, et suit les mêmes règles qu'une [pause](#pause) : même PC, même version de Kernos,
  pas d'accélération 3D ni de clé USB branchée.
- Il n'y a rien à installer dans la VM. Un dossier partagé n'est pas concerné.
- Supprimer un instantané ne change ni l'état actuel, ni les autres instantanés. Sa place est
  libérée en arrière-plan, sauf si plusieurs états en dépendent encore. S'il y a beaucoup de
  changements à fusionner, il faut de la place libre pour en écrire une seconde copie.
- Ne pas modifier, déplacer ni démarrer à part les fichiers `.instantane` : le disque en dépend.
- Le dossier des VM doit être sur un volume NTFS.
- Un instantané n'est pas une sauvegarde : il disparaît avec la VM ou le PC.

### Fichiers de la VM vers le PC

Dans « Configuration », VM éteinte, cocher « Recevoir les fichiers que la VM envoie ». Puis, dans la
VM, ouvrir `http://10.0.2.2` avec un navigateur et y déposer les fichiers. Ils arrivent sur le PC dans
`Téléchargements\Kernos`, et la fenêtre de la VM le dit.

- Il n'y a rien à installer, sous Linux comme sous Windows, mais la VM doit avoir une carte réseau
  « Internet (NAT) ».
- Sans navigateur : `curl -T fichier http://10.0.2.2/`. Un dossier s'envoie compressé, en `.zip`.
- La VM ne voit pas ce dossier du PC et n'y remplace rien : un nom déjà pris reçoit un numéro. Un
  envoi interrompu ne laisse pas de fichier, sauf si la VM est arrêtée de force à ce moment : il reste
  alors un fichier `.partiel`.
- Windows considère ces fichiers comme téléchargés, et prévient avant de lancer un programme. N'ouvrir
  que ceux d'une VM de confiance.
- Un site web visité dans la VM ne peut pas s'en servir.
- Vérifié avec Alpine : 40 Mio en moins d'une seconde. Pas encore essayé dans une VM Windows.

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

### Extensions

Une extension est un programme indépendant, importé depuis « Composants & Extensions ». Kernos copie ses fichiers
dans `extensions\<id>`, à côté des VM, après l'accord de l'utilisateur : elle a tous ses droits, sans isolation.
Rien n'est lancé d'office. Elle est décrite par `addon.toml`, à côté de son programme ou un dossier au-dessus de
`addon` :

```toml
id = "mon-outil"              # nom de son dossier : lettres sans accent, chiffres, - et _
name = "Mon outil"
version = "1.0"
author = "Moi"                # facultatif, comme tout ce qui suit la description
description = "Ce qu'il fait."
executable = "mon-outil.exe"
files = ["donnees/carte.txt"] # autres fichiers à copier ; aucun chemin ne peut sortir du dossier
pinned = true                 # bouton dans la barre latérale
pass_kernos_data = true       # ajoute « --kernos-data DOSSIER » aux arguments
args = []
```

- `icone.svg`, facultative et blanche, remplace l'icône par défaut (64 Kio au plus).
- Dans ce dossier de données, un fichier ajouté à `labos` apparaît à l'ouverture de la page « Labo réseau ».
- Un exemple complet est dans `extensions/stagiaire-sio`, un jeu sur le métier d'administrateur réseau. Il a ses
  propres dépendances, hors de celles de Kernos ; `build-addon.ps1` le prépare dans `dist\stagiaire-sio`.

## Installateur

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Compile Kernos et crée `dist\Kernos-0.9.0.msi` (9 Mo), avec les seuls outils de Windows. Sur le PC
où on l'ouvre, ni Rust ni le code source ne sont nécessaires.

- Il installe Kernos dans `Program Files`, avec un raccourci dans le menu Démarrer et, au choix,
  sur le Bureau. Il faut les droits administrateur.
- Si la « Plateforme de l'hyperviseur Windows » n'est pas activée, il propose de le faire. Il faut
  ensuite redémarrer le PC.
- Les VM et Alpine vont dans le dossier `Kernos` du dossier personnel. La mise à jour
  et la désinstallation n'y touchent pas.
- Une nouvelle version s'installe par-dessus l'ancienne. Changer `version` dans `Cargo.toml` avant
  de la publier.
- Le dossier d'installation se choisit dans la première fenêtre. Le déplacer ensuite à la main casse
  les raccourcis et la désinstallation : relancer plutôt l'installateur.
- Les VM créées depuis le dossier du projet n'y apparaissent pas : les reprendre avec « Importer ».
- L'installateur n'est pas signé : Windows affiche « Éditeur inconnu » et peut demander une
  confirmation. Avec un certificat de signature de code installé sur le PC, ajouter
  `-Certificate EMPREINTE` à la commande ci-dessus signe le programme et l'installateur.
- `msiexec /i Kernos-0.9.0.msi /qn`, dans un terminal administrateur, installe sans fenêtre ;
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
cargo run --release -p vmm-cli -- create-disk images\essai.img
cargo run --release -p vmm-cli -- boot --uefi --net --memory 1024 --disk images\essai.img --read-only-disk images\alpine\alpine-virt-3.25.1-x86_64.iso
```

Le firmware est fourni avec Kernos : EDK2, dans sa variante pour Cloud Hypervisor, compilé par
[build-firmware.sh](scripts/build-firmware.sh). Dans la VM, se connecter en `root` et lancer
`setup-alpine`. L'ISO est le premier disque (`vda`) et la cible le second (`vdb`). Une fois
l'installation finie, relancer la commande sans `--read-only-disk`.

- Le système doit avoir un pilote VirtIO. Pour Windows, ajouter `--windows`.
- Les variables UEFI ne sont pas conservées à l'arrêt. Le firmware trouve quand même le
  système par le chemin standard `EFI\BOOT\BOOTX64.EFI`.
- Pour la puce TPM et le démarrage sécurisé, voir [Sécurité](#sécurité).

### Avec un écran

Ajouter `--display` ouvre une fenêtre avec l'écran de la VM, par exemple pour l'installateur
graphique de Debian (disque de 20 Go : son partitionnement guidé échoue avec 8 Go) :

```powershell
cargo run --release -p vmm-cli -- create-disk images\debian.img --size 20480
cargo run --release -p vmm-cli -- boot --display --uefi --net --memory 2048 --disk images\debian.img --read-only-disk images\debian\debian-13.8.0-amd64-netinst.iso
```

- La résolution est fixée au démarrage : 1280 × 800, ou par exemple `--display=1920x1080`. La
  fenêtre s'étire sans la changer, sauf avec `--resizable` : voir
  [Taille de l'écran](#taille-de-lécran).
- La VM reçoit la position des touches et applique sa propre disposition : choisir
  « français » dans le système installé. Avant le démarrage du système (menu GRUB), les
  touches passent par le port série.
- Les raccourcis que Windows se réserve, comme Alt+Tab, n'atteignent pas la VM.
- Fermer la fenêtre arrête la VM de force, après confirmation. Un redémarrage demandé par la
  VM ferme aussi la fenêtre : relancer la commande.
- Pas d'accélération 3D, sauf avec `--acceleration` : voir [Accélération 3D](#accélération-3d).
- L'ISO « virt » d'Alpine n'active pas l'écran toute seule : `modprobe simpledrm` dans sa
  console série, ou `modprobe virtio_gpu` avec `--resizable`.

L'écran du démarrage est une zone de mémoire fixe, que Linux pilote avec `simpledrm`. Le firmware y accède
grâce à un petit pilote UEFI ([gop.rs](crates/vmm-devices/rom/gop.rs)), compilé avec le projet
et fourni par la carte graphique virtuelle dans son option ROM. Avec `--resizable`, cette carte est aussi une
VirtIO-GPU, dont le pilote de Linux prend ensuite le relais.

### Taille de l'écran

Le bureau d'une VM Linux ou Windows prend la taille de sa fenêtre : l'agrandir donne plus de place au lieu
d'étirer l'image. C'est activé d'office dans l'interface ; pour garder une résolution fixe, ou si
l'écran d'une VM reste noir, décocher « Adapter ensuite le bureau à la taille de la fenêtre » dans
« Configuration », VM éteinte.

- **Windows** a besoin d'un pilote : une seule fois, dans la VM, ouvrir le CD « Kernos » et lancer
  « KERNOS ». Un administrateur de la VM doit donner son accord. C'est le pilote de Red Hat pour
  VirtIO-GPU (viogpudo), signé par Microsoft. Le même programme sert au
  [presse-papiers](#presse-papiers). Pour retirer le pilote, passer par le Gestionnaire de
  périphériques.
- **Linux** : GNOME s'adapte tout seul, avec Wayland. Les bureaux X11 comme Xfce ont besoin du paquet
  `spice-vdagent`, le même que pour le [presse-papiers](#presse-papiers), et réagissent après une
  seconde.
- La largeur est arrondie à un multiple de 8 pixels. L'écran a au moins 640 × 480 pixels.
- Sans bureau, dans un terminal, l'écran peut rétrécir mais pas dépasser la taille du démarrage.
- Vérifié avec GNOME et KDE Plasma (Wayland) et Xfce (X11) sous Alpine. Pas encore essayé avec Ubuntu,
  Debian ni Fedora.
- Vérifié avec Windows 11 installé : le bureau suit la fenêtre dès la fin de l'installation du pilote, sans
  redémarrer, et encore après un redémarrage ou une pause. Avec Windows Server 2016, vérifié dans son
  programme d'installation seulement.
- La demande d'accord à l'administrateur n'a pas encore été vue sur un compte Windows ordinaire : la VM
  d'essai utilisait le compte « Administrateur », qui n'en a pas besoin.

### Accélération 3D

La carte graphique du PC peut dessiner l'écran d'une VM Linux, par OpenGL. Désactivée d'office, sauf pour Android, elle s'active
dans « Configuration », VM éteinte. En ligne de commande : `--acceleration .\3d`, où `3d` est le
dossier des bibliothèques, et `--nvidia` en plus pour choisir cette carte.

- Mesuré sur un portable, avec Alpine et Weston en 1024 × 640 (glmark2) : 156 sans accélération, 2714 avec
  l'Intel Iris Xe, 1308 avec la NVIDIA RTX 3070. L'image doit revenir de la carte vers Windows, ce qui coûte
  plus avec une carte séparée. WebGL dans Firefox passe de 24 à presque 60 images par seconde.
- La carte est celle que Windows choisit, ou la NVIDIA. Son nom est écrit dans le journal de la VM.
- La pause est refusée : ce que contient la carte graphique ne peut pas être enregistré.
- La VM utilise le pilote `virtio_gpu` de Linux et Mesa (virgl), déjà présents dans les distributions
  courantes. L'écran s'adapte aussi à la fenêtre.
- Rien pour Windows, qui n'a pas de pilote pour cette carte.
- **Vulkan**, à l'essai : case « Offrir aussi Vulkan », ou `--vulkan` en plus. La VM doit avoir le pilote Venus
  de Mesa (`mesa-vulkan-virtio` sous Alpine) et voit alors toutes les cartes du PC, quelle que soit celle
  choisie pour OpenGL. Vérifié sous Alpine avec vkcube et vkmark, sur Intel et NVIDIA : plus de 1000
  images par seconde, sans affichage. Pas encore essayé avec un jeu, un autre Linux ni une carte AMD.
- **Sécurité** : les commandes 3D de la VM sont exécutées par [virglrenderer](3d/LISEZMOI.md) et le pilote du
  PC, dans le programme de la VM. Kernos vérifie leurs tailles et leurs adresses, mais une faille de ces deux
  logiciels donnerait accès au PC. À réserver aux VM de confiance.
- Vérifié sous Alpine avec Weston, GNOME, KDE Plasma et Firefox, sur Intel et NVIDIA. Pas encore essayé avec
  Ubuntu, Fedora, une carte AMD, ni pendant des heures.

### Android

« Nouvelle » télécharge une image de LineageOS 24 (Android 17) faite pour les machines virtuelles, publiée par
[jqssun/android-lineage-qemu](https://github.com/jqssun/android-lineage-qemu) (GPL-3.0, non officielle).
`scripts\fetch-android.ps1` en vérifie la somme SHA-256, et reprend un téléchargement interrompu. Kernos ne
redistribue pas cette image.

- **Disque** : Android veut le sien et un second, vierge, pour ses données. La VM n'a pourtant qu'un fichier,
  que `--split-disk 5120` présente comme deux disques ; instantanés, pause et importation n'y voient pas de
  différence. `convert-disk` transforme un disque qcow2 en image brute.
- **Souris** : Android ignore une souris à position absolue. `--touch` en fait un écran tactile, avec le bouton
  droit pour Retour et celui du milieu pour Accueil.
- **3D** : les règles de sécurité d'Android ne lui laissent voir la carte graphique qu'à certains emplacements
  PCI ; avec `--acceleration`, elle est donc à l'emplacement 30. Sans 3D, Android dessine avec le processeur.
- L'écran garde sa taille de départ. Ni dossier partagé, ni presse-papiers.
- Vérifié : toucher, clavier, son, Internet, 3D sur Intel et NVIDIA, pause sans 3D, instantané, extinction.
- **ISO Android-x86** : essayée en direct et installée, avec la tablette ordinaire, sans `--touch`. La 3D est activée
  d'office pour une ISO reconnue comme Android ; sans elle, il faut démarrer avec `nomodeset HWACCEL=0`. Une image
  ARM64 ne peut pas démarrer, et une GSI seule non plus : il lui manque le noyau et les pilotes.

#### Android de Google, à l'essai

Le choix « Android 17 (Google) » démarre la [GSI officielle](https://developer.android.com/topic/generic-system-image/releases)
`x86_64+GMS` avec le noyau et les pilotes de LineageOS. Chaque utilisateur accepte la licence de Google et télécharge
l'image lui-même : Kernos ne la redistribue pas. `fetch-android.ps1 -google` en vérifie la somme SHA-256.

- **Disques** : LineageOS cherche cette image sur un troisième disque. `--split-image 4197683200` la prend dans le
  même fichier, entre le système et les données.
- **Corrections**, faites par Kernos dans sa copie de LineageOS (`library\google.rs`), jamais dans l'image de Google :
  le menu de démarrage lance la GSI et demande une batterie simulée (l'assistant de Google affiche quand même « Low
  battery » la première fois ; « OK » puis « Start » suffit) ; deux sons que
  l'Android de Google ne connaît pas sont retirés, sans quoi il redémarre en boucle. Si l'un de ces textes manque,
  la préparation échoue sans rien modifier. Le menu affiche toujours « LineageOS 24.0 ».
- **Applications** : pas de traducteur ARM dans cette image ; celles qui n'existent que pour ARM ne s'installent pas.
- Vérifié depuis « Nouvelle » avec les vraies images, le 2 janvier 2027 : téléchargement et préparation en 5 à 6 min
  (selon la connexion), premier démarrage en 2 à 3 min, puis moins de 45 s ; accueil, 3D, Internet, son, Play Store
  jusqu'à la connexion, et données intactes après un arrêt forcé. La VM occupe alors 9 Gio. **Pas encore vérifié** : la
  connexion à un compte et l'installation d'applications.

### Sécurité

Windows 11 exige une puce TPM 2.0 et le démarrage sécurisé (Secure Boot). « Configuration » les active
ensemble, VM éteinte ; c'est fait d'office pour une nouvelle VM Windows. En ligne de commande :
`--tpm puce.tpm` et `--secure-boot`, avec `--uefi`.

- La puce est un programme : le code de référence de Microsoft, inclus dans Kernos. Elle ne se sert
  pas de celle du PC. Sa mémoire est dans `puce.tpm`, à côté du disque de la VM.
- Ce fichier fait partie de la VM. Si Windows a chiffré le disque (BitLocker), le perdre ou désactiver
  la puce oblige à saisir la clé de récupération. Les instantanés et « Importer » le copient avec le
  disque.
- Il n'est pas chiffré : qui peut lire les fichiers de la VM peut lire les secrets de la puce.
- Avec le démarrage sécurisé, seuls démarrent les systèmes signés par Microsoft, ou pour qui Microsoft
  a signé un chargeur, comme Debian. L'ISO d'Alpine est refusée.
- Vérifié avec Debian 13, qui démarre avec le démarrage sécurisé et la puce, et avec Alpine, refusée.
- Vérifié avec Windows 11 : il voit la puce et le démarrage sécurisé, et un disque chiffré par BitLocker se
  déverrouille tout seul au démarrage. La puce ne peut pas prouver son origine à distance (attestation) :
  elle n'a pas de certificat de fabricant.
- Les clés reviennent à celles de Microsoft à chaque démarrage : une VM ne peut pas ajouter les siennes.

### Son

Une VM avec un écran joue son son sur les haut-parleurs choisis dans Windows. « Configuration »
permet de le couper, VM éteinte. En marche, chaque VM a sa propre ligne « Kernos » dans le
mélangeur de volume de Windows.

- En ligne de commande : `--sound`, ou `--sound=son.wav` pour enregistrer le son dans un fichier
  au lieu de le jouer.
- La VM voit une carte Intel HD Audio, avec une sortie stéréo en 16 bits et sans micro. Son
  volume se règle dans son système.
- Le son a environ un dixième de seconde de retard, une avance qui évite les coupures.
- Vérifié avec Linux : ce que la VM joue arrive sur l'hôte à l'octet près.
- Vérifié avec Windows Server 2016, par enregistrement dans un fichier : aucune coupure en
  40 secondes, PC occupé ou non. Sur un portable sur batterie, bridé en mode « Silencieux »,
  quelques coupures de 10 ms apparaissent quand le PC est saturé.
- Pendant qu'un son joue, la VM passe juste devant les autres programmes, pour ne pas hacher.

### Presse-papiers

Avec un bureau Linux ou Windows dans la VM, le texte et les images copiés d'un côté se collent de l'autre. C'est désactivé
d'office : dans « Configuration », VM éteinte, cocher « Copier et coller du texte
et des images entre cet ordinateur et la VM ».

- **Windows** : une seule fois, dans la VM, ouvrir le CD « Kernos » et lancer « KERNOS ». Il se
  copie dans le dossier personnel, sans droits administrateur (sauf pour le pilote de
  l'[écran](#taille-de-lécran)), et s'inscrit pour démarrer avec la
  session. Chaque utilisateur de la VM doit le faire pour lui. Le relancer propose de le retirer.
- **Linux** : la VM doit avoir le paquet `spice-vdagent`, qu'Ubuntu, Debian, Fedora et Alpine proposent. Après
  l'avoir installé, redémarrer la VM :

  ```sh
  sudo apt install spice-vdagent    # Debian, Ubuntu
  sudo dnf install spice-vdagent    # Fedora
  ```

- Tant que l'option est active, la VM peut lire le texte copié sur le PC, même sans collage, et
  ce qui est copié dans la VM remplace aussitôt le presse-papiers du PC. À réserver aux VM de
  confiance. Les mots de passe que leur gestionnaire marque comme privés ne sont pas proposés.
- **Images** : celles qu'on copie dans un logiciel, et les captures d'écran. Jusqu'à 24 Mio avec Linux
  et 4 Mio avec Windows.
- **Fichiers**, du PC vers la VM seulement : bouton « Envoyer un fichier » dans la fenêtre de la VM,
  ou les déposer sur son écran. Pas de dossiers, et 10 Mio au plus avec Windows, à environ 55 Ko par
  seconde. Pour de gros fichiers, utiliser le [dossier partagé](#dossier-partagé). Dans l'autre sens,
  voir [Fichiers de la VM vers le PC](#fichiers-de-la-vm-vers-le-pc).
- Une VM Windows où les outils ont été installés avant cette fonction doit relancer « KERNOS » depuis
  le CD. Images et fichiers sont vérifiés avec Alpine, pas encore dans une VM Windows.
- Texte : avec Windows, jusqu'à 1 Mio. Une
  page arrive tout de suite, mais 700 Ko prennent environ 15 secondes. Un texte plus long est ignoré.
- Avec Linux, jusqu'à 8 Mio. Certaines versions de `spice-vdagent` refusent de leur côté les copies de plus de 1 Mio faites dans la VM.
- Vérifié avec Alpine et un bureau X11 réduit, dans les deux sens. Pas encore essayé avec un bureau
  complet, ni avec Wayland.
- Vérifié avec Windows Server 2016 et un compte sans droits administrateur, dans les deux sens, accents
  et emojis compris, après un redémarrage aussi. Pas encore essayé avec Windows 10.
- En ligne de commande : `--clipboard`.

### Clés USB

Le bouton « Clé USB », dans la fenêtre d'une VM en marche, liste les clés et disques USB du PC.
« Brancher » en prête un à la VM, Linux ou Windows ; « Retirer » le rend au PC. Deux au maximum.

- Windows réserve l'accès direct aux disques aux administrateurs : il demande un accord à chaque
  branchement. Seule l'ouverture de la clé se fait avec ces droits, pas la VM.
- La clé quitte le PC tant que la VM l'utilise. Fermer d'abord les fichiers et fenêtres qui s'en
  servent, sinon Kernos refuse plutôt que de risquer de l'abîmer.
- Avant « Retirer », l'éjecter dans la VM (`umount` sous Linux) : sinon, ce qui n'est pas encore écrit
  est perdu, comme sur un vrai PC.
- Si la VM redémarre ou s'éteint, la clé revient au PC ; il faut alors la rebrancher.
- Kernos ne propose jamais un disque interne, ni celui d'où Windows a démarré.
- Les autres appareils (imprimante, webcam, téléphone, manette…) ne peuvent pas être prêtés : il
  faudrait un pilote Windows signé. Pour eux, passer par le réseau ou un dossier partagé.
- On ne démarre pas une VM depuis une clé.
- Vérifié avec Alpine et un fichier à la place de la clé : branchement, copie de 300 Mo, retrait,
  même sans prévenir. Pas encore essayé avec une vraie clé, ni avec une VM Windows.

## Windows

Dans l'interface, choisir l'ISO de Windows suffit : Kernos la reconnaît (l'éditeur inscrit dans
l'image est Microsoft), propose 4 Gio de mémoire, 2 processeurs et 64 Gio de disque, et change le matériel de
la VM. Si l'ISO n'est pas reconnue, cocher « C'est une version de Windows ». Ce choix est
définitif : un Windows installé ne supporterait pas de changer de matériel.

En ligne de commande, c'est l'option `--windows` :

```powershell
cargo run --release -p vmm-cli -- create-disk images\windows.img --size 65536
cargo run --release -p vmm-cli -- boot --windows --display --uefi --net --cpus 2 --memory 4096 --disk images\windows.img --read-only-disk C:\chemin\vers\windows.iso
```

| Élément | Matériel émulé |
|---|---|
| Disque et DVD | Contrôleur SATA (AHCI) |
| Clavier et souris | USB, sur un contrôleur xHCI |
| Cartes réseau | Intel 82574L |
| Son | Intel HD Audio |
| Écran | Image fixe, ou VirtIO-GPU avec le pilote du CD « Kernos » |
| Presse-papiers, si activé | Second port série (COM2), et un CD qui contient `KERNOS.EXE` |
| Horloges | Celles de Hyper-V, fournies par l'hyperviseur de l'hôte |

- Pour ouvrir la session, le bouton « Ctrl+Alt+Suppr » de sa fenêtre envoie cette combinaison à la VM :
  Windows la garde pour le PC. En ligne de commande, c'est Ctrl+Alt+Fin.
- Kernos répond lui-même à « appuyez sur une touche pour démarrer du DVD ».
- Testé avec Windows Server 2016 et Windows 11 Pro (build 26300), de l'installation au bureau. Windows 10 a le même noyau
  que Windows Server 2016 et les mêmes pilotes, mais n'a pas été essayé.
- Kernos fournit à Windows 11 la puce TPM 2.0 et le [démarrage sécurisé](#sécurité) qu'il exige. Il faut
  aussi que le processeur du PC soit accepté par Windows 11. Vérifiés dessus : écran adaptatif,
  presse-papiers, Internet, son, pause et reprise.
- Windows Server 2016 a été installé et utilisé avec 4 processeurs ; avec 2 et 8, seul son
  installateur a été essayé. Windows les utilise tous, sans lister les processeurs parmi
  ses périphériques.
- Essayé aussi sur le labo réseau : pings dans les deux sens, à travers un switch et un routeur
  simulés.
- Après un arrêt forcé pendant son démarrage, Windows ouvre son écran de réparation, au bout de 30 à
  40 secondes : choisir « Continuer ».
- Sans le pilote de l'[écran](#taille-de-lécran), la résolution se choisit dans Kernos, VM éteinte,
  pas dans Windows, et le Gestionnaire de périphériques signale un « Contrôleur vidéo » sans pilote.
- Windows installe lui-même le pilote du son. Windows Server laisse cependant le service audio
  arrêté : dans la VM, `Set-Service Audiosrv -StartupType Automatic; Start-Service Audiosrv`.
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
cargo test -p vmm-core --test display -- --ignored     # écran, clavier et souris (Alpine)
cargo test -p vmm-core --test resize -- --ignored      # changement de taille de l'écran (Alpine)
cargo test -p vmm-devices --lib -- --ignored             # commandes 3D hostiles, sur la carte graphique du PC
cargo test -p vmm-smb --test windows -- --ignored      # dossier partagé, par le client du PC (Windows 11 24H2)
cargo test -p vmm-cli --test alpine -- --ignored       # démarre et installe Alpine (exige Internet et fetch-alpine.ps1)
```
