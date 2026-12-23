# Démo et bilan Phase 18 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Un scénario montre toute la carte avec le firmware 0.6.1, et deux programmes équivalents donnent des mesures comparables de C et de Rust.

**Architecture:** Un binaire Rust `bilan`, dans le paquet du firmware, et un programme ESP-IDF, dans `reference-c/bilan/`, affichent les deux mêmes scènes et impriment les mêmes lignes de journal. Chacun mesure d'abord l'écran seul, puis démarre le BLE et le Wi-Fi et recommence. Le firmware normal ne change pas.

**Tech Stack:** Rust 2024, esp-hal 1.3.0, esp-radio 1.0.0-rc.0, trouble-host 0.8.0, Slint 1.19.1 ; ESP-IDF 6.1 en conteneur, bibliothèque Waveshare 3.0.0, LVGL 9.5.0, NimBLE.

**Spec:** [Phase 18 : démo et bilan](../../phases/2026-12-22-demo-bilan-phase-18.md)

## Global Constraints

- Travailler dans la copie Git `~/dev/board-esp-phase-18`, branche `phase-18-bilan`, créée par la session principale. Ne jamais changer de branche dans le dossier principal du projet. Committer par chemin.
- Interdit aux agents : flasher la carte, ouvrir son port série, pousser, fusionner, publier, contourner un hook. Chaque flash demande un accord distinct de supergeoff.
- Le dépôt est public : aucun chemin absolu, nom de personne, adresse, nom de réseau réel ni lien privé dans un fichier ou un message de commit.
- Aucun des deux programmes n'ouvre `nvs` ni `storage`, ni ne contient d'identifiants Wi-Fi.
- `src/bin/main.rs`, `src/bin/main/`, `model/`, `ui/` et `partitions.csv` ne changent pas. La version reste `0.6.1`, et l'image normale garde 2 040 464 octets.
- Processeur à 240 MHz, PSRAM octale à 80 MHz, bus d'écran à 40 MHz, dalle de 466 x 466 en RGB565.
- Compilation Rust : `export PATH="$(ls -d $HOME/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin | sort -V | tail -1):$PATH" CARGO_TARGET_DIR=$HOME/.cache/board-esp-mac-build`, puis `cargo +esp`.
- Code et commentaires en anglais. Chaque fonction reste sous une complexité de 10. Chaque commit se termine par `Co-Authored-By: Claude Code <noreply@anthropic.com>`.

### Scènes, à l'identique dans les deux langages

Le fond est `#102038`. La phase vaut `a = 2π × (ms modulo 2000) / 2000`, à partir du temps écoulé et non du nombre d'images.

| Scène | Contenu |
| --- | --- |
| `disk` | Un disque de 64 px, `#ffe04b`, dont le centre est en `(233 + 120·cos a, 233 + 120·sin a)` |
| `grid` | 4 x 4 rectangles de 100 x 100 px, rayon 16 px, `#274563`, au pas de 116 px à partir de `(9, 9)`. Le groupe entier est décalé de `(40·cos a, 40·sin a)` |

### Lignes de journal, à l'identique dans les deux langages

```
BILAN fps lang=<c|rust> config=<full|partial> scene=<disk|grid> radios=<0|1> fps=<x.xx> render_us=<n> transfer_us=<n>
BILAN mem lang=<c|rust> config=<full|partial> radios=<0|1> int_used=<n> int_free=<n> int_min_free=<n> psram_used=<n>
BILAN radio ble=<ok|error> wifi=<ok|error> networks=<n>
BILAN done
```

`full` désigne les conditions identiques, et `partial` l'envoi réduit. Chaque cas donne trois lignes `fps`, une par fenêtre de cinq secondes, après une seconde de stabilisation. Une ligne `mem` suit les deux scènes de chaque réglage. Une image compte quand son dernier transfert est terminé. Quand le calcul et l'envoi se recouvrent, `render_us` vaut le temps total de l'image moins l'attente finale, et `transfer_us` vaut 0.

## Review Focus

1. Le programme C efface ou réécrit le réseau enregistré : les empreintes de `nvs` et de `storage` sont identiques avant et après les mesures (tâche 2, étape 4 ; tâche 4, étapes 2 et 6).
2. Une radio ne démarre pas : le journal affiche `error`, la mesure continue, et le tableau ne présente pas ces valeurs comme « radios démarrées » (tâche 1, étape 5 ; tâche 2, étape 3).
3. Une zone modifiée a une origine ou une taille impaire, ou touche le bord : elle part alignée et dans les limites de l'écran (tâche 1, étape 1).
4. Une minuterie de LVGL plafonne la cadence en C et fausse la comparaison : la période de rafraîchissement est de 1 ms (tâche 2, étape 2).
5. Les deux programmes n'affichent pas la même scène : un relecteur compare leurs constantes à celles du tableau ci-dessus (tâche 3, étape 1).

---

### Task 1: Programme de mesure Rust

**Files:**
- Create: `src/bin/bilan.rs`, `src/bin/bilan/area.rs`, `src/bin/bilan/radios.rs`
- Modify: `Cargo.toml`

**Interfaces:**
- Consumes : `src/bin/main/framebuffer.rs` et `src/bin/main/frame_stats.rs`, inclus par `#[path]` sans modification ; `esp_hal_co5300::{Co5300, Config}`.
- Produces : fonctionnalités Cargo `bilan` et `bilan-radios = ["bilan"]` ; binaire `bilan` avec `required-features = ["bilan"]` ; `default-run = "board-esp"` dans `[package]`.
- Produces : `pub fn even_area(x: i32, y: i32, width: u32, height: u32, side: u16) -> Option<(u16, u16, u16, u16)>`, qui rogne à la dalle, puis élargit au multiple de deux. `None` pour une zone vide.

- [x] **Step 1: Écrire les tests de `area.rs`**

```rust
assert_eq!(even_area(3, 5, 4, 4, 466), Some((2, 4, 6, 6)));
assert_eq!(even_area(2, 4, 6, 6, 466), Some((2, 4, 6, 6)));
assert_eq!(even_area(-3, 0, 10, 10, 466), Some((0, 0, 8, 10)));
assert_eq!(even_area(461, 461, 20, 20, 466), Some((460, 460, 6, 6)));
assert_eq!(even_area(10, 10, 0, 5, 466), None);
assert_eq!(even_area(500, 10, 5, 5, 466), None);
```

- [x] **Step 2: Lancer les tests depuis un dossier hors du dépôt**, avec `rustc +1.100.1 --edition 2024 --test <copie>/src/bin/bilan/area.rs -o <dossier temporaire>/area && <dossier temporaire>/area`. Attendu : échec. Implémenter `even_area`, puis relancer. Attendu : réussite.
- [x] **Step 3: Écrire l'affichage dans `bilan.rs`.** L'initialisation de l'horloge, de la PSRAM, du bus et de la dalle reprend celle de `main.rs`, avec le même tampon et les mêmes régions de tas, dans le même ordre. La scène est déclarée par `slint::slint!`, avec une propriété `scene` et une propriété `ms`. L'amplificateur (GPIO 46) reste bas. En `full`, l'écran entier part à chaque image, comme dans `main.rs`. En `partial`, chaque rectangle de la région rendue par `render` part séparément, après `even_area`.
- [x] **Step 4: Écrire les mesures.** Ordre : `full` puis `partial`, chacun avec `disk` puis `grid`. `int_used` et `int_free` additionnent les deux régions internes du tas. `int_min_free` est le minimum relevé après chaque image. `psram_used` ajoute le tampon d'image au tas externe utilisé.
- [x] **Step 5: Écrire `radios.rs`**, sous `bilan-radios`. Le BLE démarre avant le Wi-Fi. Il s'annonce sous le nom `bilan`, connectable, toutes les 200 ms, sans GATT, avec `HostResources` pour une connexion. Le Wi-Fi est en mode station, fait un seul scan et ne rejoint aucun réseau. Les réglages d'économie d'énergie sont ceux du firmware. Le nombre de réseaux est journalisé, jamais leurs noms. Les mesures de l'étape 4 recommencent ensuite avec `radios=1`, y compris après une erreur. Sans `bilan-radios`, le programme s'arrête à `radios=0`.
- [x] **Step 6: Compiler** `cargo +esp build --release --bin bilan --features bilan`, puis avec `--features bilan-radios`, puis `cargo +esp build --release`, `cargo +esp fmt -- --check` et Clippy sur le binaire. Relever la taille des deux images avec `espflash save-image --chip esp32s3`. Attendu : l'image normale fait 2 040 464 octets.
- [x] **Step 7: Committer** (`Add the Rust measurement program`).

### Task 2: Programme de mesure C

**Files:**
- Create, dans `reference-c/bilan/` : `CMakeLists.txt`, `build.sh`, `README.md`, `sdkconfig.defaults`, `sdkconfig.full`, `sdkconfig.partial`, `dependencies.lock`, `main/CMakeLists.txt`, `main/Kconfig.projbuild`, `main/idf_component.yml`, `main/bilan.c`, `main/display.c`, `main/display.h`, `main/radios.c`, `main/radios.h`
- Modify: `.gitignore` (sorties de `reference-c/bilan/`, sur le modèle de `veille`)

**Interfaces:**
- Consumes : `partitions.csv`, l'image de conteneur et la structure de `reference-c/veille/build.sh`.
- Produces : `build.sh <full|partial> <screen|radios>`, qui écrit `build/bilan-<config>-<variante>.bin` et `.elf`, puis affiche la taille et l'empreinte SHA-256.
- Produces : `lv_display_t *display_start(void)` ; `void display_take(uint32_t *frames, uint64_t *render_us, uint64_t *transfer_us)`, qui lit puis remet à zéro les compteurs ; `esp_err_t radios_start_ble(void)` ; `esp_err_t radios_start_wifi(uint16_t *networks)`.

- [x] **Step 1: Écrire la configuration.** Base commune : cible ESP32-S3, 240 MHz, PSRAM octale à 80 MHz, console USB Serial/JTAG, table du dépôt, flash comme dans `veille`, NimBLE et coexistence activés seulement pour `radios`. `sdkconfig.full` compile pour la taille (`-Os`) avec une seule unité de dessin LVGL. `sdkconfig.partial` reprend les options de performance, de cache et d'exécution depuis la PSRAM de l'exemple Waveshare `02_lvgl_demo_v9`, avec deux unités de dessin. Désactiver les démos de LVGL, le moniteur de performance, `CONFIG_ESP_WIFI_NVS_ENABLED`, `CONFIG_ESP_PHY_CALIBRATION_AND_DATA_STORAGE` et `CONFIG_BT_NIMBLE_NVS_PERSIST`. Figer les versions par `dependencies.lock`.
- [x] **Step 2: Écrire l'affichage et les scènes.** En `full`, `display.c` appelle `bsp_display_new`, puis crée un affichage LVGL en mode direct, avec un seul tampon plein écran en PSRAM au format `RGB565_SWAPPED`. Le dernier appel de `flush_cb` envoie l'écran entier et attend la fin du transfert. En `partial`, il utilise `bsp_display_start` sans modifier la bibliothèque, et compte les images par les événements de l'affichage LVGL. La période du minuteur de rafraîchissement passe à 1 ms dans les deux réglages. Les scènes n'utilisent que des `lv_obj` sans bordure, ombre ni défilement.
- [x] **Step 3: Écrire les mesures et les radios.** L'ordre et les règles sont ceux de la tâche 1, étapes 4 et 5, avec un seul réglage par compilation. La mémoire vient de `heap_caps_get_info` pour `MALLOC_CAP_INTERNAL` et `MALLOC_CAP_SPIRAM`. NimBLE et le Wi-Fi démarrent sans `nvs_flash_init`, avec `nvs_enable = 0` et `WIFI_STORAGE_RAM`. Une erreur s'affiche sans redémarrer : `ESP_ERROR_CHECK` est interdit dans `radios.c`.
- [x] **Step 4: Compiler** les variantes `full screen`, `full radios`, `partial screen` et `partial radios`. Attendu : quatre images de moins de 4 Mio. Vérifier qu'aucun fichier de `main/` n'appelle une fonction `nvs_`, `esp_partition_` ou `esp_flash_`, et chercher dans le fichier `.map` qui appelle `nvs_flash_init`. Tout appel restant est expliqué ou retiré.
- [x] **Step 5: Écrire le README** sur le modèle de celui de `veille` : compilation, écriture à `0x20000` après effacement d'`otadata`, retour au firmware Rust, écarts connus avec le programme Rust.
- [x] **Step 6: Committer** (`Add the C measurement program`).

### Task 3: Équivalence, tailles et relecture

**Files:**
- Modify: les fichiers des tâches 1 et 2, selon les constats

- [x] **Step 1: Relire les deux programmes ensemble.** Un agent Opus compare les constantes des scènes, les fenêtres, l'ordre des mesures, les réglages radio et le format des lignes. Il vérifie aussi l'absence d'accès à `nvs` et à `storage`. Tout écart est corrigé ou ajouté à la liste des écarts connus.
- [x] **Step 2: Relever les tailles** des images `screen` et `radios` compilées pour la taille, dans les deux langages, puis les sections en mémoire interne avec `xtensa-esp32s3-elf-size -A`. Garder les commandes et leurs sorties dans le dossier de notes partagé.
- [x] **Step 3: Passer `quality-gates`** sur `area.rs`, puis relancer les tests de `model/` et de `board-web/`. Attendu : réussite.
- [x] **Step 4: Committer** les corrections (`Align the two measurement programs`).

### Task 4: Mesures sur la carte

Cette tâche revient à la session principale. Chaque flash attend un accord distinct.

- [x] **Step 1: Vérifier la liaison** avec `espflash board-info`. Si elle reste bloquée sur « Connecting... », demander à supergeoff de débrancher puis rebrancher le câble.
- [x] **Step 2: Relever les empreintes** de `nvs` (`espflash checksum-md5 0x9000 0x6000`) et de `storage` (`espflash checksum-md5 0x820000 0x400000`). La puce les calcule elle-même, donc aucun contenu ne sort de la carte. L'option `--after no-reset` l'empêche de relancer la 0.6.1, qui pourrait écrire avant le flash 1.
- [x] **Step 3: Flash 1**, `bilan-full-radios.bin`, écrit à `0x20000` après effacement d'`otadata`. Capturer le journal jusqu'à `BILAN done`.
- [x] **Step 4: Flash 2**, `bilan-partial-radios.bin`, de la même façon.
- [x] **Step 5: Flash 3**, le binaire Rust avec `bilan-radios`, écrit dans `ota_0` avec les mêmes options que le lanceur du dépôt.
- [x] **Step 6: Relever de nouveau les deux empreintes**, avant le retour au firmware. Attendu : elles sont identiques à celles de l'étape 2. Si elles diffèrent, arrêter et le dire.
- [ ] **Step 7: Flash 4**, le retour à la 0.6.1. Vérifier dans le journal la première image, le tactile, l'inertie, la batterie, le montage du stockage, la connexion au réseau enregistré, l'heure et l'annonce BLE. supergeoff fait une prise de voix et l'écoute.

### Task 5: Scénario de démo et page web

**Files:**
- Create: `docs/demo.md`
- Modify: `README.md` (un lien dans « Pour aller plus loin »)

- [x] **Step 1: Écrire `docs/demo.md`** : un tableau de dix étapes au plus, avec le geste, le composant montré, le résultat attendu et ce que fait la page web. Il couvre chaque ligne du tableau « État de départ » de la spécification et cite les trois éléments absents.
- [x] **Step 2: Suivre le scénario dans la page** lancée par `scripts/web.sh`. Attendu : chaque étape donne le résultat écrit, et la console ne contient aucune erreur. L'étape du micro s'appuie sur l'essai de la phase 7.
- [x] **Step 3: Committer** (`Document the demo`).

### Task 6: Bilan et clôture

Cette tâche revient à la session principale.

- [x] **Step 1: Écrire la section « Phase 18 » des Findings** : le tableau comparatif avec la médiane des trois fenêtres, les conditions, les écarts connus, la ligne « non mesurée » pour la consommation, ce que la comparaison ne couvre pas et une conclusion en quelques phrases.
- [x] **Step 2: Déplacer ce plan** dans `docs/archive/`, cases cochées, puis lancer `scripts/check-private.sh`.
- [ ] **Step 3: Faire relire la branche entière** par un agent Opus, puis demander séparément l'accord pour la fusion et pour le push.
- [ ] **Step 4: Commenter puis fermer la carte Kaneo**, après la fusion.
