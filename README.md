<p align="center">
  <img src="assets/branding/Logo et Kernos.png" alt="Kernos" width="420" />
</p>

<p align="center">
  <strong>Faites tourner un autre système, Linux ou Windows, dans une fenêtre de votre PC.</strong><br>
  Gratuit, open source et en français.
</p>

<p align="center">
  <a href="https://github.com/ayoubhry/kernos/releases/latest"><strong>Télécharger pour Windows</strong></a>
  &nbsp;·&nbsp; <a href="https://ayoubhry.github.io/kernos/">Site web</a>
  &nbsp;·&nbsp; <a href="manuel/Manuel%20Kernos.pdf"><strong>Manuel d'utilisation</strong></a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Version-0.9.0-2868df?style=flat-square" alt="Version 0.9.0" />
  <img src="https://img.shields.io/badge/Windows-10%20et%2011-blue?style=flat-square" alt="Windows 10 et 11" />
  <img src="https://img.shields.io/badge/Licence-GPLv3-green?style=flat-square" alt="Licence GPLv3" />
  <img src="https://img.shields.io/badge/Statut-En%20d%C3%A9veloppement-yellow?style=flat-square" alt="En développement" />
</p>

<p align="center">
  <img src="assets/screenshots/Machines.png" alt="La fenêtre principale de Kernos, avec Alpine en marche, Debian et Windows dans la liste" width="800" />
</p>

## Kernos, c'est quoi ?

Kernos crée des **machines virtuelles** : des ordinateurs simulés, qui s'ouvrent dans une fenêtre et
ont leur propre système, leur propre disque et leur propre mémoire. C'est le même principe que
VirtualBox ou VMware Workstation.

Cela sert par exemple à :

- **découvrir Linux** sans toucher à votre Windows ;
- **essayer un logiciel ou un réglage** à l'écart de votre PC, puis revenir en arrière ;
- **apprendre l'administration et les réseaux**, avec des serveurs, des switchs et des routeurs.

## Ce que vous pouvez faire

| | |
|---|---|
| **Installer Linux ou Windows** | Windows 11 compris. Depuis une image ISO, le fichier d'installation d'un système. Alpine Linux, lui, s'installe tout seul. |
| **Essayer Android** | Kernos télécharge et prépare Android 17, celui de LineageOS ou celui de Google (à l'essai) ; la souris remplace le doigt. |
| **Lancer plusieurs machines** | Chacune dans sa fenêtre, avec de 1 à 16 processeurs. |
| **Revenir en arrière** | Un *instantané* garde l'état d'une machine, même en marche ; vous pouvez y revenir si quelque chose tourne mal. |
| **Mettre en pause** | Figez une machine et reprenez-la plus tard au même endroit, même après avoir éteint le PC. |
| **Travailler confortablement** | Le bureau suit la taille de la fenêtre, le son passe par vos haut-parleurs, et le texte et les images se copient entre le PC et la machine. |
| **Accélérer la 3D** | La carte graphique de votre PC peut dessiner l'écran d'une machine Linux ou Android. |
| **Partager un dossier** | Un dossier de votre PC devient accessible dans la machine, sous Linux comme sous Windows. |
| **Brancher une clé USB** | Prêtez à une machine une clé ou un disque USB de votre PC. |
| **Relier les machines** | Créez vos propres réseaux, avec ou sans accès à Internet. |
| **Vous entraîner aux réseaux** | Le *labo réseau* : un plan où poser et relier PC, serveurs, switchs et routeurs (VLAN, OSPF, IPv6, NAT…), avec de vraies machines virtuelles si vous voulez. |
| **Surveiller** | Processeur, mémoire, disque et réseau de chaque machine, en direct, et son journal. |
| **Ajouter des extensions** | Importez des programmes à lancer depuis Kernos, comme *Stagiaire SIO*, un jeu sur les systèmes et les réseaux. |

<p align="center">
  <img src="assets/screenshots/Labo.png" alt="Le labo réseau : des PC, des switchs, un routeur et un serveur reliés sur un plan" width="800" />
</p>

## Installer Kernos

**Il vous faut** un PC sous Windows 10 ou 11 (64 bits), de préférence sous Windows 11 avec un
processeur Intel : c'est la seule configuration testée pour l'instant.

1. Téléchargez `Kernos-0.9.0.msi` depuis la
   [dernière version](https://github.com/ayoubhry/kernos/releases/latest), puis ouvrez-le.
2. Windows peut afficher « **Windows a protégé votre ordinateur** » ou « Éditeur inconnu ». C'est
   normal : Kernos n'a pas encore de signature numérique, qui est payante. Cliquez sur
   *Informations complémentaires*, puis *Exécuter quand même*.
3. Suivez les étapes. Si l'installateur propose d'**activer la plateforme de l'hyperviseur
   Windows**, acceptez : c'est la partie de Windows qui fait tourner les machines virtuelles.
   Redémarrez ensuite le PC.
4. Lancez Kernos depuis le menu Démarrer.

Pour mettre à jour, éteignez vos machines, puis ouvrez l'installateur de la nouvelle version : elles sont
conservées.

## Créer sa première machine

**Le plus simple : Alpine Linux**

1. Cliquez sur **Nouvelle**, puis choisissez **Alpine Linux, installé automatiquement**.
2. Kernos le télécharge (environ 70 Mo) et l'installe tout seul.
3. Connectez-vous avec l'identifiant `root`, sans mot de passe. C'est un Linux léger, qui s'utilise
   au clavier, sans bureau graphique.

**Android**

Cliquez sur **Nouvelle**, puis **Android 17 (LineageOS 24), prêt à l'emploi**. Kernos le télécharge
(1,2 Go) et le démarre. C'est une version non officielle, sans les applications de Google : n'y mettez
pas de données personnelles. Un second choix, **Android 17 (Google)**, à l'essai, démarre l'image officielle de
Google avec le Play Store.

**Un autre système, avec son écran**

1. Téléchargez son image ISO sur le site officiel, par exemple celui de
   [Debian](https://www.debian.org/distrib/).
2. Cliquez sur **Nouvelle**, puis **Un autre système, depuis une image ISO**, et choisissez le
   fichier.
3. Suivez l'installation, comme sur un vrai PC. À la fin, si Linux demande à redémarrer, cliquez sur
   *Éjecter l'ISO et redémarrer*.

La suite est dans le **[manuel d'utilisation](manuel/Manuel%20Kernos.pdf)** : réglages, dossier partagé, instantanés, réseaux,
et que faire en cas de problème.

> [!TIP]
> Cliquez dans l'écran de la machine pour lui donner le clavier, et en dehors pour le reprendre.

<p align="center">
  <img src="assets/screenshots/Windows.png" alt="Windows Server 2016 dans une machine virtuelle Kernos" width="800" />
</p>

## Questions fréquentes

<details>
<summary><strong>Quels systèmes puis-je installer ?</strong></summary>

La plupart des Linux 64 bits récents devraient convenir. Alpine est le plus testé ; l'installateur de
Debian a aussi été essayé. Côté Windows, Windows 11 Pro et Windows Server 2016 ont été testés. Kernos ne fournit ni les
systèmes ni leurs licences.
</details>

<details>
<summary><strong>Est-ce risqué pour mon PC ?</strong></summary>

Une machine virtuelle a son propre disque : ce que vous y faites ne change pas vos fichiers, sauf dans
un dossier que vous avez vous-même partagé. Par défaut, elle a accès à Internet et aux appareils de
votre réseau local. Kernos est encore jeune : gardez une copie de ce qui compte.
</details>

<details>
<summary><strong>Kernos dit que l'hyperviseur n'est pas actif. Que faire ?</strong></summary>

Ouvrez un terminal **en administrateur**, tapez la commande suivante, puis redémarrez le PC :

```powershell
Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
```

Si le message revient, tapez `bcdedit /set hypervisorlaunchtype auto`, puis redémarrez. Vérifiez aussi
que la virtualisation (Intel VT-x) est activée dans le BIOS du PC.
</details>

<details>
<summary><strong>Comment ouvrir le dossier partagé dans la machine ?</strong></summary>

Choisissez d'abord le dossier dans **Configuration**, machine éteinte. Ensuite :

- **Windows** : ouvrez `\\10.0.2.2\partage` dans l'Explorateur ; l'identifiant et le mot de passe
  sont `kernos`.
- **Alpine installé par Kernos** : le dossier est dans `/mnt/partage`.
- **Autre Linux** : tapez `mount -t virtiofs partage /mnt` en administrateur.

[En savoir plus](manuel/Manuel%20Kernos.pdf), partie 9 du manuel.
</details>

<details>
<summary><strong>Où sont enregistrées mes machines ?</strong></summary>

Dans le dossier `Kernos` de votre dossier personnel. Désinstaller Kernos ne les supprime pas.
</details>

<details>
<summary><strong>Qu'est-ce qui manque encore ?</strong></summary>

L'accélération 3D sous Windows, les appareils USB autres que les clés et les disques, et les
machines macOS. Kernos ne fonctionne pour l'instant que sur Windows ; Linux et macOS sont prévus.
</details>

## Et ensuite ?

- [x] Linux et Windows depuis une image ISO, plusieurs processeurs
- [x] Réseaux entre machines, labo réseau
- [x] Instantanés, dossiers partagés, suivi des ressources
- [x] Installateur
- [x] Son, copier-coller de texte, écran adapté à la fenêtre
- [x] Pause et reprise
- [x] TPM et Secure Boot, pour Windows 11
- [x] Accélération 3D, pour Linux (Vulkan à l'essai)
- [x] Extensions
- [x] Instantanés en marche, copie d'images et de fichiers, clés USB
- [x] Labo réseau : IPv6, EIGRP, adresses des switchs
- [x] Android, prêt à l'emploi
- [x] Android de Google avec le Play Store, à l'essai
- [ ] Signature de l'installateur
- [ ] Accélération 3D pour Windows
- [ ] Machines macOS, sur un Mac
- [ ] Kernos sur Linux et macOS

## Pour les développeurs

Kernos est écrit en [Rust](https://www.rust-lang.org/). Il s'appuie sur l'hyperviseur intégré à
Windows (Windows Hypervisor Platform), sans installer de pilote. Pour le compiler, il faut Rust 1.96
ou plus et les outils C++ de Visual Studio (Build Tools) :

```powershell
git clone https://github.com/ayoubhry/kernos.git
cd kernos
cargo run --release -p vmm-gui
```

Le [guide détaillé](GUIDE.md) décrit l'organisation du code, la ligne de commande, les tests et la
fabrication de l'installateur. Les contributions sont les bienvenues : lisez
[CONTRIBUTING.md](CONTRIBUTING.md) avant d'ouvrir une Pull Request.

## Licence

Copyright (C) 2026 Ayoub (ayoubhry) et les contributeurs de Kernos.

Kernos est un logiciel libre, distribué sous [licence GNU GPL version 3](LICENSE), sans aucune garantie. Vous
pouvez l'utiliser, l'étudier, le modifier et le partager. Si vous distribuez une version modifiée, vous devez
en fournir le code source sous la même licence. Les composants d'autres auteurs gardent la leur.

Windows est une marque de Microsoft.
