<div align="center">

<img src="docs/banniere.png" alt="Gamarium, tous tes jeux PC dans un seul launcher" width="100%">

<br><br>

[![Télécharger](https://img.shields.io/badge/T%C3%A9l%C3%A9charger-A78BFA?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/jstlexium/project-lab/releases/latest/download/ProjectLab-Setup.exe)
[![Notes de version](https://img.shields.io/badge/Notes_de_version-1F1D24?style=for-the-badge&logo=github&logoColor=white)](https://github.com/jstlexium/project-lab/releases?q=Gamarium&expanded=true)
[![Discord](https://img.shields.io/badge/Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/u7thkYxHq4)

</div>

**Gamarium** réunit tes jeux Steam, Epic, Riot et GOG, tes jeux d'émulateur et ceux que tu ajoutes à la main dans une seule bibliothèque, chacun avec son affiche.

<img src="docs/bibliotheque.png" alt="La bibliothèque de Gamarium, avec les affiches des jeux" width="100%">

## Fonctions

- **Tout au même endroit** : jeux installés et non installés, favoris, recherche et tri.
- **Installation sans quitter Gamarium** : Epic et GOG sans leur launcher, Steam et Riot avec leur launcher caché. Pause, reprise et courbes de débit.
- **Affiches automatiques** : si un jeu n'en a pas, Gamarium la cherche en ligne.
- **Temps de jeu** compté tant que Gamarium est ouvert, même si tu lances le jeu ailleurs (sauf émulateurs).
- **Carnet** : le calendrier de tes parties et le bilan du mois, à copier sur Discord.
- **On joue à quoi ?** : une roulette choisit un jeu pour toi.
- **Mes listes** : « À finir », « Entre potes »… Range tes jeux comme tu veux.
- **Jeux gratuits** : les cadeaux Epic du moment et ceux qui arrivent.
- **Place sur le disque** : la taille de chaque jeu, et un tri pour trouver les plus gros.
- **Comptes Steam et Riot** : change de compte en un clic, parmi ceux dont le launcher garde la connexion.
- **Émulateurs** : 12 préréglages, et les programmes déjà présents sur ton PC sont détectés. Qualité d'image et touches se règlent depuis Gamarium pour les plus courants.
- **Manette pour les jeux PC** : chaque bouton peut envoyer une touche du clavier ou un clic. À éviter avec un jeu en ligne protégé par un anti-triche.
- **Manette Xbox et clavier**, plein écran avec <kbd>F11</kbd>.
- **10 thèmes**, et tu peux créer le tien dans un simple fichier texte.

GOG et EA sont aussi pris en charge, mais pas encore testés avec de vrais jeux : [dis-nous ce que ça donne](https://github.com/jstlexium/gamarium/issues/new/choose).

<img src="docs/jeu.png" alt="La page d'un jeu dans Gamarium" width="100%">

Le thème Noël, avec neige et guirlande :

<img src="docs/noel.png" alt="La bibliothèque de Gamarium avec le thème Noël" width="100%">

## Installation

1. Télécharge le hub [**Project Lab**](https://github.com/jstlexium/project-lab/releases/latest/download/ProjectLab-Setup.exe) (Windows 10 ou 11).
2. Lance-le. L'installateur n'est pas signé : si SmartScreen le bloque, clique sur **Informations complémentaires**, puis **Exécuter quand même**.
3. Dans le hub, choisis **Gamarium**, puis **Installer**. Les mises à jour passent aussi par le hub.

Tu préfères sans le hub ? Prends `Gamarium-Setup.exe` dans les [versions de Gamarium](https://github.com/jstlexium/project-lab/releases?q=Gamarium&expanded=true).

## Questions fréquentes

**Gamarium remplace-t-il Steam ou Epic ?** Epic, oui pour la plupart des jeux : Gamarium les installe et les lance avec [legendary](https://github.com/legendary-gl/legendary). Steam et Riot restent nécessaires, mais cachés. Les jeux GOG passent par [gogdl](https://github.com/Heroic-Games-Launcher/heroic-gogdl). Ces deux programmes sont téléchargés au premier usage.

**Fournit-il des jeux, des ROM ou des BIOS ?** Non, aucun, et aucun lien vers eux.

**Où sont mes données ?** Sur ton PC, dans `%APPDATA%\Gamarium`. Tes connexions Epic et GOG sont dans `%LOCALAPPDATA%\Gamarium` : ne partage jamais ce dossier. Pour trouver une affiche manquante, le nom du jeu est envoyé à Steam, Epic ou Wikipédia. Pour un jeu DS ou 3DS, son code est envoyé à GameTDB. La liste des jeux gratuits est demandée à Epic, sans rien envoyer sur toi.

## Compiler

Il faut [Rust](https://rustup.rs) sur Windows.

```powershell
git clone https://github.com/jstlexium/gamarium.git
cd gamarium
cargo build --release
```

L'exe se trouve dans `target/release/gamarium.exe`. Pour lancer les tests : `cargo test`.

## Licence

[MIT](LICENSE) pour le code. Les logos des émulateurs et de Discord gardent leur propre licence, voir [CREDITS.txt](assets/CREDITS.txt). Les affiches de jeux visibles dans `docs` appartiennent à leurs éditeurs.

Gamarium n'est affilié ni à Valve, ni à Epic Games, ni à Riot Games, ni à GOG, ni aux émulateurs cités.
