# board-esp

Ce dépôt contient un firmware Rust pour la carte Waveshare ESP32-S3-Touch-AMOLED-1.75C. Son interface est écrite avec Slint et s'affiche sur la dalle ronde de 466 pixels. Le même code d'application tourne aussi dans un navigateur grâce à un simulateur web.

## Structure

| Dossier | Contenu |
| --- | --- |
| `src/` (racine) | Firmware : esp-hal, drivers, radio, branchement de Slint |
| `ui/` | Fichiers `.slint` de l'interface |
| `model/` | Logique des écrans partagée et trait `Board` |
| `board-web/` | Simulateur : la même logique compilée en WebAssembly |
| `docs/` | `plan.md` (le plan) et `phases/` (une spécification par phase) |

## Lancer le simulateur web

Prérequis : Rust 1.100.1 avec la cible `wasm32-unknown-unknown`, et `wasm-bindgen-cli` dans la version indiquée par `board-web/Cargo.lock` (le script la rappelle si elle diffère).

```
scripts/web.sh
```

Le script compile la page puis la sert sur `http://127.0.0.1:8765/`. Les écrans, la navigation et la logique sont ceux du firmware. Le Wi-Fi, les mises à jour, les capteurs et l'audio sont simulés par la page, et le micro vient de celui du navigateur.

La démonstration des écrans de la carte est à l'adresse `http://127.0.0.1:8765/index.html`. Le simulateur du badge vocal, avec son téléphone fictif, est à l'adresse `http://127.0.0.1:8765/badge.html`.

## Lancer les tests sur le Mac

La configuration de la racine vise Xtensa. Les tests se lancent donc depuis un dossier extérieur au dépôt, en donnant le chemin des manifestes :

```
CARGO_TARGET_DIR=$HOME/.cache/board-esp-host cargo +1.100.1 test --manifest-path <dépôt>/model/Cargo.toml --features std
CARGO_TARGET_DIR=$HOME/.cache/board-esp-host-badge cargo +1.100.1 test --manifest-path <dépôt>/model/Cargo.toml --features std,badge
CARGO_TARGET_DIR=$HOME/.cache/board-esp-host cargo +1.100.1 test --manifest-path <dépôt>/board-web/Cargo.toml
```

## Pour aller plus loin

Le plan et les objectifs sont dans `docs/plan.md`, et chaque phase a sa spécification dans `docs/phases/`. La publication d'une version passe par `scripts/release.sh`. Un tour de deux minutes qui montre chaque composant de la carte, sur la carte et dans la page web, est décrit dans [docs/demo.md](docs/demo.md).
