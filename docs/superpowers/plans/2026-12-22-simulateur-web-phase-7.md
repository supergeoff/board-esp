# Simulateur web Phase 7 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Une page web locale fait tourner les écrans de la carte avec le même code d'application que le firmware.

**Architecture:** La crate `model/` compile l'interface Slint et porte la logique des écrans dans un type `App`, qui parle au matériel par le trait `Board`. Le firmware, resté à la racine, et la crate `board-web/` implémentent chacun ce trait. Chaque cible garde son rendu et ses entrées.

**Tech Stack:** Rust 2024, Slint 1.19.1 (`renderer-software`), esp-hal 1.3.0 côté carte ; Rust 1.100.1, `wasm32-unknown-unknown`, `wasm-bindgen` 0.2.130, `web-sys` et une page HTML sans framework côté navigateur.

**Spec:** [Phase 7 : simulateur web](../../phases/2026-12-22-simulateur-web-phase-7.md)

## Global Constraints

- Dépôt : `<dossier-du-depot>` (le chemin contient des espaces). Git : `export GIT_DIR=$HOME/dev/board-esp.git GIT_WORK_TREE="<dossier-du-depot>"`. Branche : `phase-7-simulateur`, déjà créée. Committer par chemin : `git add -- <chemins> && git commit -m "…" -- <chemins>`.
- Interdit aux agents : flasher la carte, pousser, fusionner, publier, contourner un hook, modifier `.git`. Le flash de la tâche 6 demande un accord distinct de supergeoff.
- Le dépôt est public : aucun chemin absolu, nom de personne, adresse, nom de réseau réel ni lien privé dans un fichier ou un message de commit.
- Firmware : `export PATH="$(ls -d $HOME/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin | sort -V | tail -1):$PATH" CARGO_TARGET_DIR=$HOME/.cache/board-esp-mac-build`. « Les quatre compilations » désigne `cargo +esp build`, `cargo +esp build --release`, `cargo +esp build --features nlms` et `cargo +esp build --features ota-broken`, suivies de `cargo +esp fmt -- --check`. La branche n'ajoute aucune erreur `large_stack_frames` à celles de `main`.
- Tests sur le Mac : les lancer depuis un dossier hors du dépôt, pour échapper à la configuration Xtensa : `CARGO_TARGET_DIR=$HOME/.cache/board-esp-host cargo +1.100.1 test --manifest-path "<dossier-du-depot>/model/Cargo.toml" --features std`.
- Le comportement et les textes de la carte ne changent pas. Un déplacement de code ne se mélange pas à une réécriture.
- esp32sim : dépôt `mikroverk/esp32sim` au commit `cbbc7a7`, avec le correctif du modèle 1.75C gardé hors de ce dépôt. La variante sans Bluetooth est une copie de travail où l'appel à `ble::start` est retiré. Elle ne se committe pas.
- Version `0.6.1`. La table de partitions ne change pas. Image de référence : 2 039 968 octets.
- La page n'envoie rien sur Internet et ne garde jamais le mot de passe tapé.
- Code et commentaires en anglais, textes affichés en français. Chaque fonction reste sous une complexité de 10. Chaque commit se termine par `Co-Authored-By: Claude Code <noreply@anthropic.com>`.

## Review Focus

1. L'utilisateur refuse le micro, ou n'en a pas : « Micros indisponibles » s'affiche et le reste de la page fonctionne (tâche 5, étape 5).
2. La souris est relâchée hors de l'écran pendant un appui sur le micro : l'enregistrement s'arrête au lieu de continuer (tâche 3, étape 5 ; tâche 5, étape 5).
3. L'onglet reste caché pendant un téléchargement simulé : au retour, le téléchargement se termine sans rester bloqué (tâche 3, test `long_gap_finishes_the_download`).
4. Les données gardées dans le navigateur sont absentes ou abîmées : la page démarre avec les valeurs par défaut (tâche 5, test `damaged_storage_gives_defaults`).
5. La carte simulée s'endort puis se réveille plusieurs fois : une seule interface répond ensuite, avec le réseau et le volume conservés (tâche 3, test `restart_keeps_network_and_version` ; tâche 6, étape 2).

---

### Task 1: Crate `model/`, modules purs et règles partagées

**Files:**
- Create: `model/Cargo.toml`, `model/Cargo.lock`, `model/src/lib.rs`, `model/src/board.rs` (types), `model/src/rules.rs`.
- Move, avec leurs tests (`git mv`, contenu inchangé hors `use`) de `src/bin/main/` vers `model/src/` : `ble_logic`, `button`, `clock`, `credentials`, `digits`, `mic`, `net_state`, `networks`, `ota_logic`, `persist_logic`, `power_logic`, `release`, `soak_logic`, `tilt`, `tone`, `touch`, `volume`.
- Modify: `Cargo.toml`, `Cargo.lock`, `src/bin/main.rs`, `net.rs`, `ota.rs`, `persist.rs`, `power.rs`, `soak.rs`, `audio.rs`, et les autres `use` ; `host-tests/files/src/lib.rs` (chemin de `persist_logic.rs`).

**Interfaces:**
- Produces : paquet `board-model`, bibliothèque `board_model`, `no_std` avec `alloc`, `publish = false`, sans section `[workspace]`. Fonctionnalités : `std` (pour les tests et le web) et `nlms` (transmise par `nlms` du firmware). Le firmware la déclare par `board-model = { path = "model" }`.
- Produces, dans `board.rs`, déplacés sans changement depuis `net`, `ota` et `persist` : `Command`, `Work`, `UpdateStatus`, `BootInfo`, `StorageState`, `ReplayNotice`. S'y ajoutent `Key { Boot, Pwr }` et `TiltSample { pub accel_g: [f32; 2], pub bias_g: [f32; 2] }`, déplacés depuis `main.rs`.
- Produces, dans `rules.rs` :
  - `pub fn work_of(command: &Command) -> Option<Work>` ;
  - `pub fn command_accepted(running: bool, busy: bool, status: Status, command: &Command) -> bool`, qui réunit les conditions de `net::request`, `joinable` et `time_ok_for` ;
  - `pub enum ToneRefusal { Muted, NotReady, MicBusy }` et `pub fn check_tone(level: u8, ready: bool, mic: Option<mic::State>) -> Result<(), ToneRefusal>`, dans l'ordre de `audio::request` ;
  - `pub fn replay_accepted(storage: StorageState, soak: bool, pending: bool, mic: Option<mic::State>) -> bool` ;
  - `pub struct SleepInputs { pub update: UpdateStatus, pub work: Option<Work>, pub self_test: bool, pub mic: Option<mic::State>, pub replay_pending: bool, pub tone: bool, pub campaign: bool, pub soak: bool }` et `pub fn activity(inputs: SleepInputs) -> power_logic::Activity` ;
  - `pub fn confirm_sleep(blocker: Option<Blocker>, automatic: bool) -> Option<Result<(), Blocker>>` : `None` pour une demande automatique bloquée.

- [ ] **Step 1: Créer la crate avec les modules déplacés.** Lancer les tests sur le Mac. Attendu : tous les tests déplacés passent, et leur nombre égale la somme obtenue fichier par fichier avant le déplacement.
- [ ] **Step 2: Écrire les tests de `rules.rs`** : `busy_or_connecting_refuses_a_command`, `stopped_radio_refuses_a_command`, `wpa3_connect_is_refused`, `update_needs_the_time` (`CheckUpdate`, `Install` et `SoakTime` acceptés seulement avec `Status::Ready`), `scan_and_forget_need_no_time`, `muted_tone_is_refused_first`, `busy_mic_refuses_a_tone`, `replay_needs_a_clip_and_an_idle_mic`, `soak_or_pending_replay_refuses_a_replay`, `forget_blocks_sleep_as_a_join`, `available_update_does_not_block_sleep`, `each_running_update_step_blocks_sleep` (`Checking`, `Downloading(1)`, `Verifying`, `Restarting`), `blocked_automatic_sleep_is_silent`, `blocked_user_sleep_gives_its_reason`.
- [ ] **Step 3: Lancer les tests.** Attendu : échec de compilation sur les fonctions absentes.
- [ ] **Step 4: Implémenter `rules.rs`, puis remplacer les conditions correspondantes du firmware par des appels.** Les verrous, compteurs, journaux et signaux restent à leur place et dans le même ordre. L'occupation du réseau se vérifie toujours dans la section critique de `BUSY`, et `REPLAY_WANTED` garde son `swap`.
- [ ] **Step 5: Relancer les tests de `model/` et de `host-tests/files`, puis les quatre compilations.** Attendu : réussite.
- [ ] **Step 6: Committer** le déplacement et les règles en deux commits (`Move the pure modules to a shared crate`, `Share the acceptance rules`).

### Task 2: `App`, trait `Board` et passage du firmware

**Files:**
- Create: `model/build.rs`, `model/src/app.rs`, `model/src/wifi_screen.rs`, `model/src/status_views.rs` (essai, stockage, batterie, BLE), `model/src/app_tests.rs`, `src/bin/main/hardware.rs`.
- Modify: `model/src/lib.rs`, `model/src/board.rs`, `model/Cargo.toml` (Slint), `src/bin/main.rs`, `build.rs` (le script de la racine ne compile plus Slint), `Cargo.toml` (version, `slint-build` retiré).

**Interfaces:**
- Consumes : les types et règles de la tâche 1.
- Produces, dans `board.rs` :

```rust
pub trait Board {
    fn request(&self, command: Command) -> bool;
    fn network_status(&self) -> Status;
    fn take_scan(&self, out: &mut [Network; MAX_NETWORKS]) -> Option<usize>;
    fn available(&self) -> Option<Version>;
    fn now_unix(&self) -> Option<u64>;
    fn update_status(&self) -> UpdateStatus;
    fn boot_info(&self) -> BootInfo;
    fn awaiting_verdict(&self) -> bool;
    fn play(&self, level: u8);
    fn set_volume(&self, level: u8);
    fn mic_press(&self) -> bool;
    fn mic_end(&self, released: bool);
    fn mic_state(&self) -> Option<mic::State>;
    fn storage(&self) -> StorageState;
    fn take_replay_notice(&self) -> ReplayNotice;
    fn replay_pending(&self) -> bool;
    fn request_replay(&self);
    fn take_battery_change(&self) -> Option<Battery>;
    fn on_battery(&self) -> bool;
    fn sleep_blocker(&self) -> Option<Blocker>;
    fn request_sleep(&self, automatic: bool) -> Result<(), Blocker>;
    fn sleep_requested(&self) -> bool;
    fn confirm_sleep(&self) -> Option<Result<(), Blocker>>;
    fn soak_start(&self) -> Result<(), Refusal>;
    fn soak_stop(&self);
    fn soak_clear(&self);
    fn soak_active(&self) -> bool;
    fn soak(&self) -> Option<(Soak, u64)>;
    fn ble_status(&self) -> BleStatus;
}
```

- Produces, dans `app.rs` :
  - `pub struct Inputs<'a> { pub touch: &'a mut dyn FnMut() -> Option<touch::Event>, pub key: &'a mut dyn FnMut() -> Option<Key>, pub tilt: Option<TiltSample> }` ;
  - `pub enum Step { Continue, Sleep }` ;
  - `pub struct App<B: Board + 'static>` avec `pub fn new(board: B, nlms: bool) -> Result<App<B>, PlatformError>`, `pub fn step(&self, now_ms: u64, inputs: Inputs<'_>) -> Step` et `pub fn ui(&self) -> &Phase3`. L'appelant installe la plateforme Slint avant `new`, puis donne sa taille à la fenêtre.
- L'état de l'application vit sur le tas (`Rc<RefCell<…>>`), y compris le délai de veille et les valeurs déjà affichées. `Attempt.started` devient `started_ms: u64`, et `SETTLE` devient `SETTLE_MS: u64 = 1_000`. `App` lit au plus 8 touchers et 8 appuis par appel.

- [ ] **Step 1: Écrire `app_tests.rs`** avec `FakeBoard`, dont chaque état est un `Cell` public et qui garde la liste des commandes reçues. La plateforme de test rend une `MinimalSoftwareWindow` de 466 x 466. Les tests agissent par `ui().invoke_…()` ou par des touchers, et lisent les propriétés :
  - `status_line_opens_the_list` : un toucher en (233, 60) donne `screen == 1` et une commande `Scan` ;
  - `accepted_password_returns_to_main` : réseau WPA2 choisi, huit touches, `connect`, puis `Connecting` et `Ready` donnent `screen == 0` et un mot de passe vide ;
  - `refused_password_keeps_the_screen` : `Connecting` puis `Failed(Auth)` donnent `screen == 2` et « Mot de passe refusé » ;
  - `busy_network_shows_its_text` : `request` refusé donne « Occupé, réessayer » ;
  - `failure_without_connecting_waits_one_second` : `Failed(Dhcp)` lu dès le départ n'est affiché qu'à 1 000 ms ;
  - `available_update_enables_install` : `Available(0.7.0)` donne la bannière « Version 0.7.0 disponible » et `install-enabled` ;
  - `refused_sleep_shows_its_reason` : `Blocker::Recording` donne « Enregistrement en cours » dans `action-notice` ;
  - `idle_on_battery_asks_for_sleep` : `Step::Sleep` après 120 000 ms sans activité, jamais sur USB ;
  - `buttons_change_the_volume` : PWR puis BOOT donnent les niveaux 2 puis 1, et des compteurs à 1 ;
  - `tilt_moves_the_disk` : une accélération X positive augmente `disk-y`.
- [ ] **Step 2: Lancer les tests avec `--test-threads=1`.** Attendu : échec de compilation sur `App` et `Board`.
- [ ] **Step 3: Déplacer la compilation de Slint dans `model/build.rs`** (`../ui/phase3.slint`, `EmbedForSoftwareRenderer`), puis `WifiScreen`, `UpdateView`, les fonctions d'affichage et `drain_*` dans `model/`, en remplaçant les appels directs par `Board`. Relancer les tests. Attendu : réussite.
- [ ] **Step 4: Écrire `hardware.rs`** : `pub struct Hardware;` implémente `Board`, une ligne par fonction, vers les fonctions existantes. `run_slint` garde la plateforme, le rendu, le transfert, la cadence, le mode `nlms`, `diag-progress` et le journal de vie. Il appelle `App::step` une fois par tour et rend la main sur `Step::Sleep`.
- [ ] **Step 5: Passer la version à `0.6.1`, puis lancer les quatre compilations et `cargo +esp clippy`.** Attendu : réussite, sans nouvelle erreur `large_stack_frames`. Mesurer l'image avec `espflash save-image --chip esp32s3`. Une hausse de plus de 20 000 octets s'explique avant de continuer.
- [ ] **Step 6: Vérifier le firmware dans esp32sim**, avec la variante sans Bluetooth et le modèle 1.75C : l'écran principal, la liste des réseaux et l'écran de mise à jour s'affichent, et la capture de l'écran principal est identique à celle de la 0.6.0 prise avec le même script.
- [ ] **Step 7: Committer** (`Run the screens from the shared crate`).

### Task 3: Page web et carte simulée

**Files:**
- Create: `board-web/Cargo.toml`, `board-web/Cargo.lock`, `board-web/rust-toolchain.toml` (1.100.1), `board-web/.cargo/config.toml`, `board-web/src/lib.rs`, `board-web/src/sim.rs`, `board-web/src/screen.rs`, `board-web/www/index.html`, `board-web/www/page.js`, `board-web/www/page.css`, `scripts/web.sh`.
- Modify: `.gitignore` (`board-web/www/pkg/`).

**Interfaces:**
- Consumes : `Board`, `App`, `Inputs`, `Step` et les règles de `model/`.
- Produces, dans `sim.rs`, sans dépendance au navigateur : `pub struct SimBoard`, clonable (état partagé par `Rc`), avec `pub fn new(saved: Saved, now_ms: u64) -> SimBoard`, `pub fn advance(&self, now_ms: u64, unix: u64)`, `pub fn saved(&self) -> Saved`, `pub fn set_battery(&self, present: bool, percent: u8, usb: bool)`, `pub fn set_ble(&self, connected: bool)`, `pub fn set_scenario(&self, scenario: Scenario)` et `pub fn restart_due(&self) -> bool`.
  - `pub struct Saved { pub volume: u8, pub network: Option<String>, pub version: Version, pub slot: u8, pub rolled_back: bool, pub rejected: Option<Version> }`
  - `pub enum Scenario { UpToDate, NewVersion, DownloadFails, RolledBack }`
- Valeurs : réseaux `demo` (ouvert, -50 dBm, canal 6), `Voisin` (WPA2, -70 dBm, canal 1) et `Bureau` (WPA3, -75 dBm, canal 11) ; mot de passe accepté `demo1234` ; version de départ `0.6.1` dans `ota_0`, nouvelle version `0.7.0`. Durées : scan 500 ms, connexion 1 000 ms, heure 700 ms, recherche 1 000 ms, téléchargement 10 000 ms, vérification 500 ms, redémarrage 1 000 ms.
- Produces, exporté vers JavaScript par `lib.rs` : `start(saved_json)`, `frame(now_ms, unix) -> Option<Uint8ClampedArray>` (RGBA, chaque composante RGB565 étendue par recopie des bits forts), `pointer(kind, x, y)`, `press(boot)`, `tilt(x_g, y_g)`, `asleep() -> bool`, et un réglage par commande de la page.

- [ ] **Step 1: Écrire les tests de `sim.rs`** : `scan_lists_three_networks`, `open_network_gives_the_time` (`Ready` et une heure après 1 700 ms), `wrong_password_is_refused` (`Failed(Auth)`, réseau non gardé), `right_password_saves_only_the_name` (`saved()` contient `Voisin` et jamais `demo1234`), `forget_clears_the_network`, `restart_keeps_network_and_version`, `download_progresses_to_a_restart` (0 à 100 % sans recul, puis version `0.7.0` et partition 1), `failed_download_keeps_the_version`, `rolled_back_install_is_rejected_next_time` (`rolled_back` vrai, puis `Rejected(0.7.0)` à la recherche suivante), `long_gap_finishes_the_download` (un seul `advance` de 60 000 ms), `soak_counts_a_passed_test` (`Verdict::Passed` après 600 000 ms, aucune valeur de mémoire).
- [ ] **Step 2: Les lancer** avec la commande de test du Mac, `--manifest-path` pointant vers `board-web/Cargo.toml`. Attendu : échec de compilation.
- [ ] **Step 3: Implémenter `sim.rs`.** Les acceptations passent par `board_model::rules`, `power_logic::blocker` et `soak_logic::check_start`. Relancer les tests. Attendu : réussite.
- [ ] **Step 4: Écrire `screen.rs` et `lib.rs`.** La plateforme crée une nouvelle `MinimalSoftwareWindow` à chaque interface, et l'ancien `App` est détruit avant le suivant. Un réveil ou `restart_due()` recrée `SimBoard` à partir de `saved()`. `.cargo/config.toml` fixe la cible et donne à `target.wasm32-unknown-unknown.rustflags` la valeur `["-C", "strip=debuginfo"]` : une liste vide laisserait passer `-nostartfiles`.
- [ ] **Step 5: Écrire la page.** Canvas de 466 pixels CSS, rogné en cercle, sans mise à l'échelle. Les événements passent par `setPointerCapture`, et `pointercancel` devient `touch::Event::Cancel`. Les commandes suivent le tableau de la spec : BOOT, PWR, deux curseurs d'inclinaison de -1 à 1 g avec retour à zéro au double-clic, batterie, BLE, scénario et « Réinitialiser ». Un texte indique que le réseau, la mise à jour et le BLE sont simulés, et affiche le mot de passe `demo1234`. En veille, l'écran est noir, et un toucher ou un bouton le réveille sans être compté comme un appui.
- [ ] **Step 6: Écrire `scripts/web.sh`** : compilation release, `wasm-bindgen --target web --out-dir board-web/www/pkg`, puis `python3 -m http.server 8765 --bind 127.0.0.1 --directory board-web/www`. L'option `--build` s'arrête avant le serveur. Le script refuse une version de `wasm-bindgen` différente de celle de `board-web/Cargo.lock`, avec la commande d'installation dans le message.
- [ ] **Step 7: Lancer `scripts/web.sh`, ouvrir la page et parcourir** la connexion à `demo`, le refus puis l'acceptation du mot de passe de `Voisin`, l'inclinaison, une mise à jour réussie et une veille suivie d'un réveil. Attendu : aucune erreur dans la console.
- [ ] **Step 8: Committer** (`Add the web simulator`).

### Task 4: Outillage du dépôt et documentation

**Files:**
- Modify: `docs/plan.md` (section 3 : le firmware reste à la racine, `board-esp/` disparaît du tableau), `README.md` (lancer la page, installer la cible et `wasm-bindgen-cli`), `scripts/release.sh` seulement si la compilation release échoue avec la nouvelle structure.

- [ ] **Step 1: Mettre à jour les deux documents.**
- [ ] **Step 2: Vérifier la release à blanc** : `scripts/release.sh --dry-run`. Attendu : image produite, contrôle des données personnelles réussi, aucun chemin personnel venant de `model/`.
- [ ] **Step 3: Committer** (`Document the web simulator`).

### Task 5: Son, micro et données gardées

**Files:**
- Create: `board-web/src/store.rs`, `board-web/src/sound.rs`, `board-web/www/audio.js`.
- Modify: `board-web/src/lib.rs`, `board-web/src/sim.rs`, `board-web/www/page.js`.

**Interfaces:**
- Produces, dans `store.rs` : `pub fn encode(saved: &Saved) -> String` et `pub fn decode(text: &str) -> Saved`, une ligne `clé=valeur` par champ, gardées dans `localStorage` sous `board-esp`. La prise est gardée à part, sous `board-esp-clip`, en base64 du format `persist_logic` (en-tête, puis PCM 16 bits, 16 kHz, deux voies).
- Produces, dans `sound.rs` : `pub fn tone(level: u8) -> Vec<f32>` à partir de `tone::sample`, et `pub fn clip(input: &[u8], channel: mic::Channel, level: u8) -> Vec<f32>` à partir de `mic::render`.
- L'état du micro suit `mic::State::next`. Sur la page, les voies A et B portent le même signal, car le navigateur ne donne qu'une voie.

- [ ] **Step 1: Écrire les tests** : `saved_round_trip`, `damaged_storage_gives_defaults` (texte vide, clé inconnue, volume 9, version illisible), `tone_matches_the_board_samples`, `muted_tone_is_silent`, `damaged_clip_is_unreadable` (`ReplayNotice::Unreadable`), `take_stops_after_five_seconds` (`State::Waiting`), `cancelled_take_keeps_the_previous_clip`.
- [ ] **Step 2: Les lancer.** Attendu : échec de compilation.
- [ ] **Step 3: Implémenter `store.rs`, `sound.rs` et les états du micro dans `sim.rs`.** Relancer les tests. Attendu : réussite.
- [ ] **Step 4: Écrire `audio.js`.** `AudioContext` se crée au premier geste. Un bouton « Activer le micro » de la page appelle `getUserMedia({ audio: true })`. Avant l'autorisation, ou après un refus, `mic_state` vaut `None`. La capture est ramenée à 16 kHz, et les pistes s'arrêtent à la réinitialisation. « Réinitialiser » efface les deux clés de `localStorage`.
- [ ] **Step 5: Vérifier dans le navigateur** : bip aux niveaux 1 et 4, micro refusé (« Micros indisponibles », le reste fonctionne), et prise arrêtée quand la souris est relâchée hors de l'écran. L'essai avec une vraie voix revient à supergeoff à la tâche 6, car l'agent ne répond pas à la demande d'autorisation du navigateur.
- [ ] **Step 6: Committer** (`Add sound and saved data to the web simulator`).

### Task 6: Validation, carte et mesures

- [ ] **Step 1: Comparer les pixels.** Le firmware sans Bluetooth tourne dans esp32sim avec `--wifi ssid=demo,chan=6` et `--wifi-nearby` pour les deux autres réseaux. La page affiche les mêmes données. Comparer en RGB565 l'écran principal, sans les lignes de l'heure et du BLE, et la liste des réseaux. Les barres de signal ne sont comparées que si l'émulateur rend les mêmes niveaux. Attendu : aucun pixel différent, ou un écart expliqué.
- [ ] **Step 2: Parcourir tous les écrans de la page**, y compris trois veilles de suite, un rechargement et « Réinitialiser ». Attendu : aucune erreur dans la console.
- [ ] **Step 3: Passer les contrôles de qualité** du skill `quality-gates` sur le code modifié, puis faire relire toute la branche par un agent neuf. Corriger les défauts confirmés.
- [ ] **Step 4: Demander à supergeoff l'accord pour flasher la 0.6.1 en USB.** Après le flash, vérifier dans le journal le démarrage, le Wi-Fi, l'heure, le BLE et la cadence. Attendu : aucune régression par rapport à la 0.6.0.
- [ ] **Step 5: supergeoff fait le geste de validation** une fois dans la page, avec un essai du micro, puis une fois au doigt sur la carte.
- [ ] **Step 6: Écrire les Findings et commenter la carte Kaneo**, puis déplacer ce plan dans `docs/archive/`. La fusion et le push demandent un accord distinct.
