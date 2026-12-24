# board-esp

Ce dépôt contient un firmware Rust pour la carte Waveshare ESP32-S3-Touch-AMOLED-1.75C. Son interface est écrite avec Slint et s'affiche sur la dalle ronde de 466 pixels. Le même code d'application tourne aussi dans un navigateur grâce à un simulateur web.

## Structure

| Dossier | Contenu |
| --- | --- |
| `src/` (racine) | Firmware : esp-hal, drivers, radio, branchement de Slint |
| `ui/` | Fichiers `.slint` de l'interface |
| `model/` | Logique des écrans partagée et trait `Board` |
| `board-web/` | Simulateur : la même logique compilée en WebAssembly |
| `tools/esp32sim/` | Révision et correctif de l'émulateur esp32sim |
| `docs/` | `plan.md` (le plan) et `phases/` (une spécification par phase) |

## Lancer le simulateur web

Prérequis : Rust 1.100.1 avec la cible `wasm32-unknown-unknown`, et `wasm-bindgen-cli` dans la version indiquée par `board-web/Cargo.lock` (le script la rappelle si elle diffère).

```
scripts/web.sh
```

Le script compile la page puis la sert sur `http://127.0.0.1:8765/`. Les écrans, la navigation et la logique sont ceux du firmware. Le Wi-Fi, les mises à jour, les capteurs et l'audio sont simulés par la page, et le micro vient de celui du navigateur.

La démonstration des écrans de la carte est à l'adresse `http://127.0.0.1:8765/index.html`. Le simulateur du badge vocal, avec son téléphone fictif, est à l'adresse `http://127.0.0.1:8765/badge.html`.

## Lancer le firmware dans esp32sim

[esp32sim](https://github.com/mikroverk/esp32sim) (licence MIT) émule l'ESP32-S3 et exécute le firmware compilé, contrairement au simulateur web. C'est une dépendance de développement : le script la récupère et la compile dans `~/.cache/board-esp-esp32sim`, et ce dépôt ne garde que sa révision et notre correctif qui ajoute la carte 1.75C.

Prérequis : Git, Rust 1.100.1 pour l'émulateur, la chaîne Rust Xtensa d'espup avec son environnement chargé (`~/export-esp.sh`), et `espflash` 4.7.0 dans le `PATH`. Le premier lancement a besoin du réseau.

```
scripts/esp32sim.sh --tft-png ecran.png
```

La commande émule 10 secondes, ce qui a pris environ 40 secondes sur un Mac, puis écrit l'image de la dalle dans `ecran.png`. Les options suivantes sont transmises à l'émulateur, par exemple `--max-seconds 20` ou un fichier de touchers avec `--script`. L'option `--build` s'arrête avant l'émulation. Les ROM de démarrage de la puce sont téléchargées depuis [espressif/esp-rom-elfs](https://github.com/espressif/esp-rom-elfs) (licence Apache-2.0), et elles ne sont pas dans ce dépôt.

Le firmware est compilé avec la feature `sim`, qui saute le démarrage du Bluetooth parce qu'il bloque dans l'émulateur. Le Bluetooth est donc absent et l'écran garde la ligne « BLE : démarrage ». Le son n'est pas émulé, si bien que l'écran affiche « Micros indisponibles ». Le réveil de veille n'a pas été essayé.

Pour changer de version, remplacez la ligne `rev` de `tools/esp32sim/upstream` par le commit voulu, puis relancez le script. Il s'arrête avec un message si le correctif ne s'applique plus.

## Lancer les tests sur le Mac

La configuration de la racine vise Xtensa. Les tests se lancent donc depuis un dossier extérieur au dépôt, en donnant le chemin des manifestes :

```
CARGO_TARGET_DIR=$HOME/.cache/board-esp-host cargo +1.100.1 test --manifest-path <dépôt>/model/Cargo.toml --features std
CARGO_TARGET_DIR=$HOME/.cache/board-esp-host-badge cargo +1.100.1 test --manifest-path <dépôt>/model/Cargo.toml --features std,badge
CARGO_TARGET_DIR=$HOME/.cache/board-esp-host cargo +1.100.1 test --manifest-path <dépôt>/board-web/Cargo.toml
```

## Pour aller plus loin

Le plan et les objectifs sont dans `docs/plan.md`, et chaque phase a sa spécification dans `docs/phases/`. La publication d'une version passe par `scripts/release.sh`. Un tour de deux minutes qui montre chaque composant de la carte, sur la carte et dans la page web, est décrit dans [docs/demo.md](docs/demo.md).
