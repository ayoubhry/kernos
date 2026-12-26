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
  &nbsp;·&nbsp; <a href="GUIDE.md">Guide détaillé</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Version-0.4.1-2868df?style=flat-square" alt="Version 0.4.1" />
  <img src="https://img.shields.io/badge/Windows-10%20et%2011-blue?style=flat-square" alt="Windows 10 et 11" />
  <img src="https://img.shields.io/badge/Licence-MIT-green?style=flat-square" alt="Licence MIT" />
  <img src="https://img.shields.io/badge/Statut-En%20d%C3%A9veloppement-yellow?style=flat-square" alt="En développement" />
</p>

<p align="center">
  <img src="assets/screenshots/Machines.png" alt="La fenêtre principale de Kernos, avec la liste des machines virtuelles" width="800" />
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
| **Installer Linux ou Windows** | Depuis une image ISO, le fichier d'installation d'un système. Alpine Linux, lui, s'installe tout seul. |
| **Lancer plusieurs machines** | Chacune dans sa fenêtre, avec de 1 à 16 processeurs. |
| **Revenir en arrière** | Un *instantané* garde l'état du disque ; vous pouvez y revenir si quelque chose tourne mal. |
| **Partager un dossier** | Un dossier de votre PC devient accessible dans la machine, sous Linux comme sous Windows. |
| **Relier les machines** | Créez vos propres réseaux, avec ou sans accès à Internet. |
| **Vous entraîner aux réseaux** | Le *labo réseau* : un plan où poser et relier PC, serveurs, switchs et routeurs, avec de vraies machines virtuelles si vous voulez. |
| **Surveiller** | Processeur, mémoire, disque et réseau de chaque machine, en direct, et son journal. |

<p align="center">
  <img src="assets/screenshots/Labo.png" alt="Le labo réseau : des PC, des switchs, un routeur et un serveur reliés sur un plan" width="800" />
</p>

## Installer Kernos

**Il vous faut** un PC sous Windows 10 ou 11 (64 bits), de préférence sous Windows 11 avec un
processeur Intel : c'est la seule configuration testée pour l'instant.

1. Téléchargez `Kernos-0.4.1.msi` depuis la
   [dernière version](https://github.com/ayoubhry/kernos/releases/latest), puis ouvrez-le.
2. Windows peut afficher « **Windows a protégé votre ordinateur** » ou « Éditeur inconnu ». C'est
   normal : Kernos n'a pas encore de signature numérique, qui est payante. Cliquez sur
   *Informations complémentaires*, puis *Exécuter quand même*.
3. Suivez les étapes. Si l'installateur propose d'**activer la plateforme de l'hyperviseur
   Windows**, acceptez : c'est la partie de Windows qui fait tourner les machines virtuelles.
   Redémarrez ensuite le PC.
4. Lancez Kernos depuis le menu Démarrer.

Pour mettre à jour, ouvrez l'installateur de la nouvelle version : vos machines sont conservées.

## Créer sa première machine

**Le plus simple : Alpine Linux**

1. Cliquez sur **Nouvelle**, puis choisissez **Alpine Linux, installé automatiquement**.
2. Kernos le télécharge (environ 70 Mo) et l'installe tout seul.
3. Connectez-vous avec l'identifiant `root`, sans mot de passe. C'est un Linux léger, qui s'utilise
   au clavier, sans bureau graphique.

**Un autre système, avec son écran**

1. Téléchargez son image ISO sur le site officiel, par exemple celui de
   [Debian](https://www.debian.org/distrib/).
2. Cliquez sur **Nouvelle**, puis **Un autre système, depuis une image ISO**, et choisissez le
   fichier.
3. Suivez l'installation, comme sur un vrai PC. À la fin, si Linux demande à redémarrer, cliquez sur
   *Éjecter l'ISO et redémarrer*.

> [!TIP]
> Cliquez dans l'écran de la machine pour lui donner le clavier, et en dehors pour le reprendre.

<p align="center">
  <img src="assets/screenshots/Windows.png" alt="Windows Server 2016 dans une machine virtuelle Kernos" width="800" />
</p>

## Questions fréquentes

<details>
<summary><strong>Quels systèmes puis-je installer ?</strong></summary>

La plupart des Linux 64 bits récents devraient convenir. Alpine est le plus testé ; l'installateur de
Debian a aussi été essayé. Côté Windows, seul Windows Server 2016 a été testé. **Windows 11 ne s'installe pas encore** : il exige des
composants de sécurité (TPM et Secure Boot) que Kernos ne simule pas. Kernos ne fournit ni les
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

[En savoir plus](GUIDE.md#dossier-partagé)
</details>

<details>
<summary><strong>Où sont enregistrées mes machines ?</strong></summary>

Dans le dossier `Kernos` de votre dossier personnel. Désinstaller Kernos ne les supprime pas.
</details>

<details>
<summary><strong>Qu'est-ce qui manque encore ?</strong></summary>

Le son, l'accélération 3D, le copier-coller entre le PC et la machine, et Windows 11. Kernos ne
fonctionne pour l'instant que sur Windows ; Linux et macOS sont prévus.
</details>

## Et ensuite ?

- [x] Linux et Windows depuis une image ISO, plusieurs processeurs
- [x] Réseaux entre machines, labo réseau
- [x] Instantanés, dossiers partagés, suivi des ressources
- [x] Installateur
- [ ] Signature de l'installateur
- [ ] Son, accélération 3D
- [ ] TPM et Secure Boot, pour Windows 11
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

Kernos est distribué sous [licence MIT](LICENSE). Windows est une marque de Microsoft.
