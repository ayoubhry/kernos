# Stagiaire SIO — Opération Nordalis

RPG 2D en pixel art d'apprentissage pratique des **systèmes**, des **réseaux** et de la **cybersécurité** (du débutant à l'expert **BTS SIO option SISR**).

Conçu comme **application autonome lançable depuis un terminal** ET comme **extension importable (`addon.toml`) dans Kernos**.

## Importer dans Kernos

1. Préparez l'extension : `.\build-addon.ps1`. Elle est créée dans `dist\stagiaire-sio`, à la racine du projet.
2. Dans Kernos, ouvrez **Composants & Extensions**, puis **Importer une extension…**.
3. Choisissez `dist\stagiaire-sio\addon.toml` et acceptez. Le jeu a alors son bouton dans la barre de gauche.

Dans le jeu, **Exporter au Labo Kernos** ajoute le réseau du ticket aux labos de Kernos : ouvrez ensuite la page
**Labo réseau**. Un second export du même ticket remplace le premier. Les parties sont enregistrées dans le dossier
`stagiaire-sio` des données de Kernos, et restent si l'extension est supprimée.

## Lancer dans un terminal

```powershell
.\stagiaire-sio.exe --help
.\stagiaire-sio.exe tickets                # liste des tickets
.\stagiaire-sio.exe --slot 1 --ticket 13   # commence au ticket 13
.\stagiaire-sio.exe --slot 2 --exam        # mode examen, sans indices
.\stagiaire-sio.exe export-lab 14          # exporte le réseau du ticket 14
```
