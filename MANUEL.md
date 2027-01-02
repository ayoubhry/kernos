# Manuel d'utilisation de Kernos

Ce manuel explique Kernos pas à pas, sans connaissances particulières. Il correspond à la version 0.9.0.

Pressé ? Lisez les parties 1 à 3 : vous aurez une machine qui tourne.

## Sommaire

1. [Comprendre en une minute](#1-comprendre-en-une-minute)
2. [Installer Kernos](#2-installer-kernos)
3. [Créer sa première machine](#3-créer-sa-première-machine)
4. [Se repérer dans la fenêtre](#4-se-repérer-dans-la-fenêtre)
5. [Utiliser une machine](#5-utiliser-une-machine)
6. [Installer Windows](#6-installer-windows)
7. [Changer les réglages](#7-changer-les-réglages)
8. [Écran et copier-coller](#8-écran-et-copier-coller)
9. [Partager un dossier](#9-partager-un-dossier)
10. [Revenir en arrière avec les instantanés](#10-revenir-en-arrière-avec-les-instantanés)
11. [Relier des machines en réseau](#11-relier-des-machines-en-réseau)
12. [S'entraîner avec le labo réseau](#12-sentraîner-avec-le-labo-réseau)
13. [Surveiller une machine](#13-surveiller-une-machine)
14. [Déplacer, sauvegarder, supprimer](#14-déplacer-sauvegarder-supprimer)
15. [Mettre à jour ou désinstaller Kernos](#15-mettre-à-jour-ou-désinstaller-kernos)
16. [En cas de problème](#16-en-cas-de-problème)
17. [Petit lexique](#17-petit-lexique)

---

## 1. Comprendre en une minute

Kernos crée des **machines virtuelles** : des ordinateurs simulés, qui s'ouvrent dans une fenêtre de
votre PC. Chacune a son propre système, son propre disque et sa propre mémoire. Dans Kernos, on les
appelle aussi des **VM**.

Ce que vous faites dans une machine ne change pas votre PC, sauf dans un dossier que vous avez
vous-même partagé avec elle.

Pour installer un système, il faut en général son **image ISO** : un gros fichier qui remplace le DVD
d'installation. On la télécharge sur le site officiel du système. Kernos ne fournit ni les systèmes, ni
leurs licences.

## 2. Installer Kernos

**Il vous faut :**

- un PC sous Windows 10 ou 11, en 64 bits. Kernos a été testé sous Windows 11 avec un processeur
  Intel ; les autres devraient convenir, sans garantie ;
- de la mémoire libre : 8 Go en tout suffisent pour un petit Linux, 16 Go sont conseillés pour faire
  tourner Windows dans une machine ;
- de la place sur le disque : de moins de 1 Go pour Alpine Linux à plusieurs dizaines de Go pour Windows.

**Les étapes :**

1. Téléchargez `Kernos-0.9.0.msi` depuis la
   [dernière version](https://github.com/ayoubhry/kernos/releases/latest), puis ouvrez-le.
2. Si Windows affiche « **Windows a protégé votre ordinateur** », cliquez sur *Informations
   complémentaires*, puis *Exécuter quand même*. C'est attendu : Kernos n'a pas encore de signature
   numérique, qui est payante.
3. Suivez les étapes. Si l'installateur propose d'activer la **plateforme de l'hyperviseur Windows**,
   acceptez : c'est la partie de Windows qui fait tourner les machines.
4. Redémarrez le PC si l'installateur vient de l'activer.
5. Lancez **Kernos** depuis le menu Démarrer.

En bas à gauche de la fenêtre, une pastille verte et « Hyperviseur Windows actif » indiquent que tout est
prêt. Sinon, voyez [En cas de problème](#16-en-cas-de-problème).

## 3. Créer sa première machine

### Le plus simple : Alpine Linux

Idéal pour un premier essai : Kernos s'occupe de tout.

1. Cliquez sur **Nouvelle**.
2. Choisissez **Alpine Linux, installé automatiquement**.
3. Cliquez sur **Créer et installer**. Kernos télécharge le système (68 Mo) et l'installe.
4. Quand la machine demande `login`, tapez `root`, puis Entrée. Il n'y a pas de mot de passe.

Alpine s'utilise au clavier, sans bureau ni souris. Pour l'éteindre, tapez `poweroff`.

### Android

1. Cliquez sur **Nouvelle**, puis choisissez **Android 17 (LineageOS 24), prêt à l'emploi**.
2. Cliquez sur **Créer et démarrer**. Kernos télécharge Android (1,2 Go) et prépare son disque. Il faut 8 Go
   libres sur le PC. Si vous cliquez sur **Interrompre**, le téléchargement reprendra où il en était.
3. Le premier démarrage dure une à deux minutes. Choisissez ensuite votre langue : Android est prêt.

À la souris :

| Geste | Effet |
|---|---|
| Clic gauche, et glisser | Toucher l'écran, et le balayer |
| Clic droit | Retour |
| Clic de la molette | Accueil |
| Tourner la molette | Faire défiler ce qui est au centre de l'écran |

**Pour l'éteindre**, faites glisser le haut de l'écran vers le bas, puis cliquez sur le bouton de
marche, en bas du volet.

> [!IMPORTANT]
> C'est une version **non officielle** d'Android, faite par un développeur indépendant à partir de LineageOS. Elle
> est signée avec des clés publiques, et Android le signale : n'y mettez ni mot de passe important ni donnée
> personnelle. Le Play Store et les applications de Google n'y sont pas.

L'écran garde la taille choisie dans les réglages. La mise en pause demande de décocher l'accélération 3D, et
Android est alors plus lent.

**Avec le Play Store** (à l'essai) : choisissez **Android 17 (Google), avec le Play Store, à l'essai**. Lisez la licence
de Google, cochez la case pour l'accepter, puis cliquez sur **Créer et démarrer**. Le téléchargement fait 3,4 Go, et il
faut 16 Go libres sur le PC. Les applications faites seulement pour les téléphones (ARM) ne s'installent pas, et Google
peut refuser certains services, comme le paiement : une machine virtuelle n'est pas un téléphone certifié.
La connexion à un compte Google n'a pas encore été essayée.

Le premier démarrage prend 2 à 3 minutes : un texte blanc défile, c'est normal. Si l'assistant affiche **Low battery**,
cliquez sur **OK**, puis de nouveau sur **Start**. Les fois suivantes, Android démarre en moins d'une minute.

**Avec votre propre image ISO**, comme celles d'Android-x86 : choisissez **Un autre système, depuis une image ISO**. Il faut
une image pour PC (x86_64) ; celles pour téléphones (ARM64) ne démarrent pas.

- **Live** essaie Android sans rien installer : tout est perdu à l'arrêt.
- **Installation** le garde sur le disque de la VM. Quand l'installateur demande le disque, prenez `vdb` : `vda` est
  l'image ISO. Répondez oui à GPT, créez une partition de 300 Mo de type `ef00`, puis une autre avec le reste, et
  installez Android sur la seconde, en `ext4`. À la fin, choisissez **Reboot**, puis cliquez sur **Éjecter l'ISO et redémarrer**.
- Pour avoir Internet, allumez le Wi-Fi dans les réglages d'Android et choisissez **VirtWifi**.
- Gardez l'accélération 3D, activée d'office : sans elle, l'écran reste noir, sauf avec l'option **No Hardware
  Acceleration** du menu de démarrage.

### Un système avec un bureau

1. Téléchargez l'image ISO du système sur son site officiel, par exemple
   [Debian](https://www.debian.org/distrib/). Prenez la version **64 bits** (« amd64 » ou « x86_64 »).
2. Cliquez sur **Nouvelle**, puis **Un autre système, depuis une image ISO**, et choisissez le fichier.
3. Gardez les réglages proposés, ou changez-les. Pour un Linux avec un bureau, prévoyez au moins
   2 Gio de mémoire et 20 Gio de disque.
4. Cliquez sur **Créer et démarrer**, puis suivez l'installation comme sur un vrai PC.
5. À la fin, si le système demande à redémarrer, cliquez sur **Éjecter l'ISO et redémarrer**.

> [!NOTE]
> La taille du disque est un maximum. Le fichier ne prend sur votre PC que la place réellement utilisée.

## 4. Se repérer dans la fenêtre

<img src="assets/screenshots/Machines.png" alt="La fenêtre principale de Kernos" width="800" />

**En haut**, les boutons agissent sur la machine choisie dans la liste :

| Bouton | À quoi il sert |
|---|---|
| **Nouvelle** | Créer une machine |
| **Importer** | Reprendre une machine venue d'un autre dossier ou d'un autre PC |
| **Configuration** | Changer ses réglages, machine éteinte |
| **Démarrer** / **Reprendre** | L'allumer, ou la reprendre après une pause |
| **Mettre en pause** | La figer pour plus tard |
| **Forcer l'arrêt** | La couper net, comme si on débranchait un PC |
| **Afficher** | Rouvrir sa fenêtre |

**À gauche**, les icônes mènent aux pages, de haut en bas :

| Page | Contenu |
|---|---|
| **Machines** | La liste de vos machines |
| **Composants & Extensions** | Ce dont Kernos a besoin, et les programmes que vous lui ajoutez |
| **Réseau** | Les réseaux entre machines |
| **Labo réseau** | Le plan pour s'entraîner aux réseaux |
| **Stockage** | La place prise par chaque machine |
| **Utilisation du PC** | Processeur, mémoire et disque du PC |

**Dans la liste**, chaque machine porte le logo de son système, reconnu d'après son image ISO : Windows, Debian,
Ubuntu, Proxmox, Alpine ou Android. Les autres Linux ont le manchot, et un système inconnu a un disque. Si le logo manque,
mettez le nom du système dans celui de la machine.

**Au centre**, les onglets d'une machine : *Détails*, *Instantanés*, *Ressources* et *Journal*.

En bas à droite, vous pouvez passer du thème clair au thème sombre.

### Ajouter une extension

Une extension est un programme à part, lancé depuis Kernos.

1. Ouvrez **Composants & Extensions**, puis **Importer une extension…**.
2. Choisissez son fichier `addon.toml` : le programme doit être dans le même dossier.
3. Lisez ce qui s'affiche, puis cliquez sur **Importer**. Son bouton apparaît dans la barre de gauche.

Pour la mettre à jour, importez la nouvelle version. Pour l'enlever, cliquez sur **Supprimer…**, une fois
l'extension fermée ; ce qu'elle a enregistré reste sur le PC.

> [!WARNING]
> Une extension peut lire et modifier vos fichiers comme vous, et Kernos ne la vérifie pas. N'importez que
> celles dont vous connaissez l'auteur.

## 5. Utiliser une machine

### Clavier et souris

- **Cliquez dans l'écran** de la machine pour lui donner le clavier, et **en dehors** pour le reprendre.
- Pour envoyer Ctrl+Alt+Suppr à la machine, utilisez le bouton **Ctrl+Alt+Suppr** de sa fenêtre.
- Alt+F4 ferme la fenêtre de Kernos, et Alt+Tab reste réservé à votre PC.

### Éteindre

Éteignez-la **depuis son système**, comme un vrai PC : menu Démarrer sous Windows, menu du bureau ou
commande `poweroff` sous Linux. « Forcer l'arrêt » ne sert que si elle ne répond plus : le travail non
enregistré est perdu.

### Fermer la fenêtre

Si la machine est en marche, Kernos vous laisse choisir :

- **Mettre en pause** : elle est figée, et vous la reprendrez au même endroit ;
- **Laisser tourner** : elle continue sans fenêtre, et **Afficher** la rouvre ;
- **Forcer l'arrêt**.

### Mettre en pause

La pause garde tout, programmes ouverts compris, même si vous quittez Kernos ou éteignez le PC. Elle
libère la mémoire de votre PC. Cliquez sur **Reprendre** pour continuer.

- Il faut sur le disque un peu plus de place libre que la mémoire de la machine.
- Une machine avec l'accélération 3D ne se met pas en pause : le bouton est grisé.
- Retirez d'abord la clé USB que vous y avez branchée.
- Pendant la pause, les réglages et les instantanés sont bloqués.
- Les téléchargements en cours dans la machine sont coupés.
- **Reprenez puis éteignez vos machines avant de mettre Kernos à jour** : une pause ne se reprend
  qu'avec la même version de Kernos, et sur le même PC.

## 6. Installer Windows

<img src="assets/screenshots/Windows.png" alt="Windows Server 2016 dans une machine Kernos" width="800" />

1. Téléchargez l'image ISO sur le [site de Microsoft](https://www.microsoft.com/fr-fr/software-download/).
   Windows demande sa propre licence.
2. Cliquez sur **Nouvelle**, puis **Un autre système, depuis une image ISO**. Kernos reconnaît Windows et
   choisit les bons réglages : 4 Gio de mémoire, 2 processeurs et 64 Gio de disque.
   S'il ne le reconnaît pas, cochez **C'est une version de Windows** : ce choix est définitif.
3. Cliquez sur **Créer et démarrer** et suivez l'installation. Les redémarrages se font tout seuls.
4. Une fois sur le bureau, lancez le programme du CD « Kernos » :
   voir [Écran et copier-coller](#8-écran-et-copier-coller).

**Windows 11** exige une puce de sécurité et un démarrage sécurisé. Kernos les active d'office. Il faut
aussi que le processeur de votre PC soit accepté par Windows 11.

> [!IMPORTANT]
> La puce de la machine est un fichier, `puce.tpm`, rangé à côté de son disque. Si Windows a chiffré son
> disque (BitLocker), gardez toujours ce fichier avec le disque, et notez la clé de récupération.

Testés : Windows 11 Pro et Windows Server 2016. Windows 10 devrait convenir, mais n'a pas été essayé.

## 7. Changer les réglages

Éteignez la machine, choisissez-la dans la liste, puis cliquez sur **Configuration**.

| Réglage | Conseil |
|---|---|
| **Mémoire vive** | Laissez au moins 4 Gio à votre PC |
| **Processeurs** | 1 à 16. Deux suffisent souvent ; ne dépassez pas la moitié de ceux du PC |
| **Résolution de l'écran** | 1280 × 720, 1600 × 900 ou 1920 × 1080 |
| **Adapter ensuite le bureau à la taille de la fenêtre** | À laisser coché, sauf si l'écran reste noir |
| **Accélération 3D** | Linux et Android : la carte graphique du PC dessine l'écran. Activée d'office pour Android seulement |
| **Son** | Joue le son de la machine sur les haut-parleurs du PC |
| **Presse-papiers** | Copier et coller du texte et des images entre le PC et la machine. Désactivé d'office |
| **Sécurité** | Puce TPM et démarrage sécurisé, exigés par Windows 11 |
| **Cartes réseau** | Jusqu'à 4 par machine |
| **ISO insérée** | Changer ou éjecter l'image d'installation |
| **Dossier partagé avec la VM** | Un dossier de votre PC, visible dans la machine |
| **Fichiers de la VM vers cet ordinateur** | Recevoir les fichiers que la machine envoie. Désactivé d'office |

Les machines Alpine installées par Kernos n'ont ni écran graphique ni son : elles ont donc moins de
réglages. Avec « Sécurité », seuls les systèmes signés démarrent : Debian convient, l'ISO d'Alpine non.

**L'accélération 3D** rend le bureau, les pages web et les programmes 3D d'une machine Linux plus rapides.

- Gardez d'abord **Carte choisie par Windows**. Si le PC a une carte NVIDIA, vous pouvez l'essayer à la
  place : l'une ou l'autre sera plus rapide selon le programme.
- La machine ne pourra pas se mettre en pause : éteignez-la depuis son système.
- Ses programmes atteignent la carte graphique du PC. N'activez pas la 3D pour une machine à laquelle
  vous ne faites pas confiance.
- **Offrir aussi Vulkan** est à l'essai : certains jeux et programmes 3D récents en ont besoin. Ne cochez
  cette case que pour eux, et décochez-la si la machine s'arrête ou s'affiche mal.
- La carte utilisée est écrite dans l'onglet **Journal**.

## 8. Écran et copier-coller

Agrandir la fenêtre peut agrandir le bureau de la machine, et ce que vous copiez d'un côté peut se coller de
l'autre : du texte ou une image. Pour le copier-coller, activez d'abord **Presse-papiers** dans **Configuration**.

**Dans une machine Windows**, une seule fois :

1. Ouvrez l'Explorateur, puis le CD **Kernos**, et lancez **KERNOS**.
2. Cliquez sur **OK**. Windows peut demander l'accord d'un administrateur : c'est pour le pilote de
   l'écran. L'image peut disparaître un instant.
3. « C'est prêt » s'affiche. Il n'y a pas besoin de redémarrer.

Relancez le même programme pour le retirer.

**Dans une machine Linux :**

- Avec un bureau GNOME ou KDE récent, l'écran s'adapte tout seul.
- Pour le copier-coller, et pour l'écran avec un bureau comme Xfce, installez `spice-vdagent`, puis
  redémarrez la machine :

  ```sh
  sudo apt install spice-vdagent    # Debian, Ubuntu
  sudo dnf install spice-vdagent    # Fedora
  ```

**Envoyer un fichier dans la machine** : cliquez sur **Envoyer un fichier** dans sa fenêtre, ou déposez-le
sur son écran. Avec Windows, 10 Mio au plus, et c'est lent. Pour un dossier ou un gros fichier, utilisez
un dossier partagé.

**Récupérer un fichier de la machine :**

1. Machine éteinte, ouvrez **Configuration** et cochez **Recevoir les fichiers que la VM envoie**.
2. Démarrez-la, puis ouvrez `http://10.0.2.2` dans son navigateur et déposez-y vos fichiers.
3. Ils sont sur votre PC, dans **Téléchargements**, dossier **Kernos**.

La machine doit avoir une carte réseau « Internet (NAT) », ce qui est le cas d'office.

> [!WARNING]
> Quand le presse-papiers est activé, la machine peut lire tout ce que vous copiez sur votre PC. Ne
> l'activez que pour une machine de confiance.

## 9. Partager un dossier

1. Machine éteinte, ouvrez **Configuration** et choisissez un dossier dans **Dossier partagé avec la VM**.
2. Cochez **Lecture seule** si la machine ne doit rien y modifier.
3. Démarrez la machine, puis ouvrez le dossier :

| Système de la machine | Où le trouver |
|---|---|
| **Windows** | Tapez `\\10.0.2.2\partage` dans la barre d'adresse de l'Explorateur. Identifiant et mot de passe : `kernos` |
| **Alpine installé par Kernos** | Dans `/mnt/partage` |
| **Autre Linux** | Tapez `sudo mount -t virtiofs partage /mnt` ; il est alors dans `/mnt` |

Avec Windows, la machine doit avoir une carte réseau « Internet (NAT) », ce qui est le cas d'office.

Un fichier supprimé dans la machine **ne passe pas par la corbeille** du PC.

### Utiliser une clé USB

1. Branchez la clé au PC et fermez les fenêtres qui l'utilisent.
2. Dans la fenêtre de la machine, cliquez sur **Clé USB**, puis sur **Brancher**.
3. Windows demande votre accord : acceptez. La clé quitte votre PC et apparaît dans la machine.
4. Pour finir, **éjectez-la dans la machine**, puis cliquez sur **Clé USB** et **Retirer**.

> Ne débranchez pas une clé avant de l'avoir éjectée dans la machine : ce qui n'est pas encore écrit
> serait perdu.

Seuls les clés et les disques USB peuvent être prêtés, pas les imprimantes, webcams ou téléphones. Si la
machine redémarre, rebranchez la clé de la même façon.

## 10. Revenir en arrière avec les instantanés

Un **instantané** garde l'état de la machine à un moment donné. Prenez-en un avant toute manipulation
risquée.

1. Ouvrez l'onglet **Instantanés**, machine éteinte ou en marche.
2. Donnez-lui un nom, par exemple « Avant mise à jour », et créez-le. Une machine en marche se fige un
   instant, puis continue. Ses programmes ouverts sont gardés aussi, ce qui prend plus de place.
3. En cas de problème, éteignez la machine et cliquez sur **Y revenir…**.

Revenir à un instantané efface ce qui a changé depuis. Pour garder l'état actuel, prenez-en d'abord un
autre. Le dossier partagé n'est pas concerné.

Un instantané pris en marche ne fonctionne qu'avec la même version de Kernos. Avant une mise à jour,
prenez-en plutôt un machine éteinte.

Un instantané n'est pas une sauvegarde : il disparaît avec la machine ou le PC.

## 11. Relier des machines en réseau

Au départ, chaque machine a accès à Internet, mais ne voit pas les autres. Pour les relier :

1. Ouvrez la page **Réseau** et cliquez sur **Nouveau réseau**.
2. Choisissez :
   - **Accès à Internet et au réseau local** : décochez-le pour un réseau isolé ;
   - **Donner une adresse aux VM (DHCP)** : à laisser coché, sauf si vous voulez régler les adresses
     vous-même.
3. Machines éteintes, choisissez ce réseau dans leurs **Cartes réseau**.

**Joindre une machine depuis votre PC** : ajoutez une redirection avec **Rediriger un port**. Par exemple,
le port 8080 du PC vers le port 80 de la machine : son site web s'ouvre alors sur votre PC à l'adresse
`http://127.0.0.1:8080`. Seul votre PC y a accès, sauf si vous cochez « Ouvert aux autres appareils du
réseau local ».

## 12. S'entraîner avec le labo réseau

<img src="assets/screenshots/Labo.png" alt="Le labo réseau de Kernos" width="800" />

Le labo est un plan où poser des appareils simulés. Rien ne peut être abîmé.

1. Ouvrez **Labo réseau**. Choisissez **PC**, **Serveur**, **Switch** ou **Routeur**, puis cliquez sur
   le plan pour le poser.
2. Choisissez **Câble**, puis cliquez sur les deux appareils à relier. Échap pour finir.
3. Cliquez sur un appareil pour régler ses adresses dans le volet de droite.
4. Choisissez **Ping**, puis l'appareil de départ et celui à joindre. Le trajet s'affiche. En cas
   d'échec, Kernos dit quel appareil a bloqué, et pourquoi.

**Premier exercice, en deux minutes :** posez deux PC et un switch, reliez chaque PC au switch, donnez
l'adresse `192.168.1.1/24` au premier et `192.168.1.2/24` au second, puis lancez un ping.

**Pour aller plus loin :**

- la console des switchs et des routeurs reprend les commandes courantes de Cisco. Tapez `?` pour les
  voir ;
- les routeurs s'échangent leurs routes avec RIP, OSPF ou EIGRP, et partagent une adresse avec le NAT, à régler
  dans le volet ou par la console ;
- les appareils acceptent aussi des adresses IPv6, et un switch peut avoir la sienne ;
- un serveur peut donner une page web, des noms (DNS) et des adresses (DHCP) ;
- avec **VM**, une vraie machine de Kernos rejoint le plan.

Les labos s'enregistrent tout seuls. Le [guide détaillé](GUIDE.md#labo-réseau) décrit les VLAN, les
routes, le NAT et le filtrage.

## 13. Surveiller une machine

- **Ressources** : processeur, mémoire, disque et réseau, sur les deux dernières minutes. Passez la
  souris sur une courbe pour lire ses valeurs.
- **Journal** : démarrages, arrêts, instantanés et erreurs. À regarder en premier quand quelque chose
  ne va pas.
- **Utilisation du PC**, à gauche : tout ce que consomment votre PC et vos machines.

## 14. Déplacer, sauvegarder, supprimer

Vos machines sont dans le dossier `Kernos` de votre dossier personnel, un dossier chacune dans `vms`.

- **Sauvegarder** : éteignez la machine, puis copiez son dossier **entier** sur un autre disque.
- **Changer de PC** : copiez ce dossier sur l'autre PC, cliquez sur **Importer** et choisissez le
  fichier `vm.toml` qu'il contient. Les instantanés, le dossier partagé et les réseaux reliés ne sont
  pas repris.
- **Supprimer** : machine éteinte, **Configuration**, puis **Supprimer la VM…**. Son disque est effacé.

Ne modifiez pas à la main les fichiers d'une machine, en particulier ceux en `.instantane`.

## 15. Mettre à jour ou désinstaller Kernos

- **Mettre à jour** : éteignez vos machines, reprenez puis éteignez celles en pause, et ouvrez
  l'installateur de la nouvelle version. Vos machines sont conservées.
- **Désinstaller** : Paramètres de Windows, puis Applications. Vos machines **restent** dans le dossier
  `Kernos` ; supprimez-le vous-même si vous n'en voulez plus.

## 16. En cas de problème

<details>
<summary><strong>Kernos indique « Virtualisation indisponible »</strong></summary>

1. Ouvrez le menu Démarrer, tapez `PowerShell`, puis choisissez **Exécuter en tant qu'administrateur**.
2. Tapez la commande suivante, puis redémarrez le PC :

   ```powershell
   Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
   ```

3. Si le message reste, tapez `bcdedit /set hypervisorlaunchtype auto` au même endroit, puis redémarrez.
4. Toujours rien ? Activez la virtualisation dans le BIOS du PC (« Intel VT-x », « AMD-V » ou « SVM »).
</details>

<details>
<summary><strong>L'installation recommence à chaque démarrage</strong></summary>

L'image ISO est encore insérée. Éteignez la machine, ouvrez **Configuration** et éjectez-la.
</details>

<details>
<summary><strong>L'écran de la machine reste noir</strong></summary>

Attendez d'abord une minute. Si rien ne vient, éteignez la machine et décochez **Adapter ensuite le bureau
à la taille de la fenêtre** dans **Configuration**.
</details>

<details>
<summary><strong>« L'accélération 3D ne démarre pas »</strong></summary>

Mettez à jour le pilote de la carte graphique du PC, sur le site de son fabricant. Sinon, éteignez la machine
et désactivez **Accélération 3D** dans **Configuration**. Faites de même si son écran s'affiche mal.
</details>

<details>
<summary><strong>Mon Linux ne démarre pas depuis son ISO</strong></summary>

Vérifiez que c'est une version 64 bits pour PC (« amd64 » ou « x86_64 », pas « arm64 »). Dans
**Configuration**, essayez aussi en désactivant **Sécurité**.
</details>

<details>
<summary><strong>Windows ouvre un écran de réparation</strong></summary>

Cela arrive après un arrêt forcé. Choisissez **Continuer** : Windows redémarre normalement. Cela peut
prendre une minute.
</details>

<details>
<summary><strong>Le bureau ne suit pas la taille de la fenêtre, ou le copier-coller ne marche pas</strong></summary>

Refaites les étapes de [Écran et copier-coller](#8-écran-et-copier-coller). Pour le copier-coller, vérifiez
que **Presse-papiers** est activé. Chaque utilisateur d'une machine Windows doit lancer le programme du CD.
</details>

<details>
<summary><strong>La machine est lente</strong></summary>

- Regardez **Utilisation du PC** : si la mémoire est pleine, fermez des programmes ou une machine.
- Donnez-lui 2 processeurs ou plus.
- Sur un portable, branchez le chargeur.
- Sous Linux avec un bureau, activez **Accélération 3D** dans **Configuration**. Une machine Windows n'y a
  pas droit : les jeux et les logiciels 3D n'y conviennent pas.
</details>

<details>
<summary><strong>Je n'ai pas Internet dans la machine</strong></summary>

Dans **Configuration**, vérifiez que sa carte réseau est sur « Internet (NAT) ». La commande `ping` vers
Internet peut échouer alors que tout va bien : essayez plutôt d'ouvrir un site.
</details>

<details>
<summary><strong>Mon problème n'est pas dans la liste</strong></summary>

Regardez l'onglet **Journal** de la machine, puis décrivez le problème sur
[la page des signalements](https://github.com/ayoubhry/kernos/issues), avec votre version de Windows et le
système installé dans la machine.
</details>

### Ce que Kernos ne fait pas encore

- L'accélération 3D dans une machine Windows. Dans une machine Linux, Vulkan est encore à l'essai.
- Brancher dans une machine un appareil USB autre qu'une clé ou un disque.
- Faire tourner macOS, ou un système pour processeur ARM.
- S'installer sur un PC sous Linux ou sur un Mac.

## 17. Petit lexique

| Mot | Signification |
|---|---|
| **Machine virtuelle (VM)** | Un ordinateur simulé, qui tourne dans une fenêtre |
| **Hyperviseur** | La partie de Windows qui fait tourner les machines virtuelles |
| **Image ISO** | Un fichier qui remplace un DVD d'installation |
| **Instantané** | L'état de la machine à un moment donné, où l'on peut revenir |
| **NAT** | La machine va sur Internet à travers votre PC, sans être visible de l'extérieur |
| **DHCP** | Le service qui donne une adresse aux machines d'un réseau |
| **Port** | Un numéro qui distingue les services d'une machine : 80 pour un site web, par exemple |
| **Puce TPM** | Un composant qui garde des clés secrètes ; Kernos en simule une |
| **Démarrage sécurisé** | Seuls les systèmes signés peuvent démarrer |
| **Gio, Mio** | Unités de mémoire et de disque, proches du Go et du Mo |

---

Pour la ligne de commande et le fonctionnement interne, voyez le [guide détaillé](GUIDE.md).
