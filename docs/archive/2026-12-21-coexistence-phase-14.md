# Coexistence Phase 14 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Un essai de dix minutes, lancé depuis l'écran Mise à jour, charge en même temps le Wi-Fi, l'audio et l'écran pendant qu'un téléphone reste connecté en BLE, compte les coupures, relève le minimum de mémoire interne libre et affiche un verdict.

**Architecture:** Un module pur `soak_logic.rs`, testé sur le Mac, porte les compteurs, les minimums, le refus de lancement et le verdict. Un module `soak.rs` lance au démarrage une tâche de l'executor principal (priorité 0) qui attend le signal de lancement, puis échantillonne le tas et le BLE toutes les 100 ms, demande une requête HTTPS toutes les 15 s à la tâche de contrôle du réseau et enchaîne les cycles audio. `audio.rs` et `net.rs` gagnent chacun un compteur d'incidents lisible de l'extérieur, et `net.rs` une commande `SoakTime` qui ne passe pas par la machine d'états. La boucle Slint affiche l'écran d'essai (écran 4) et transmet la cadence d'images.

**Tech Stack:** Rust 2024 `no_std`, esp-hal 1.3.0, esp-alloc 0.12.0 (`internal-heap-stats`), esp-radio 1.0.0-rc.0, embassy-executor, Slint 1.19.1.

**Spec:** [Phase 14 : coexistence du Wi-Fi, du Bluetooth, de l'écran et de l'audio](../../phases/2026-12-21-coexistence-phase-14.md)

## Global Constraints

- Dépôt : `<dossier-du-depot>` (le chemin contient des espaces). Git : `export GIT_DIR=$HOME/dev/board-esp.git GIT_WORK_TREE="<dépôt>"`, puis `git -c core.bare=false …`. Branche de travail : `phase-14-coex`, créée depuis `main`. Committer par chemin : `git commit -m "…" -- <chemins>`.
- Interdit : flasher la carte, pousser, fusionner, publier une release, toucher `.git-before-per-34/`, committer `.superpowers/`, `.metrics/` ou `target/`. Chaque flash et chaque publication demande un accord distinct de supergeoff, à la tâche 6.
- Logique pure : TDD, tests hôte avec `rustc +1.100.1 --edition 2024 --test src/bin/main/<f>.rs -o <scratch>/x && <scratch>/x --test-threads=1`. Un module pur n'importe que `core`.
- Firmware : `export PATH="$HOME/.rustup/toolchains/esp/xtensa-esp-elf/esp-16.1.0_20260609/xtensa-esp-elf/bin:$PATH" CARGO_TARGET_DIR=$HOME/.cache/board-esp-mac-build`, puis `cargo +esp build`, `cargo +esp build --release`, `cargo +esp build --features nlms`, `cargo +esp build --features ota-broken` et `cargo +esp fmt -- --check`. Seul l'avertissement RWX de l'éditeur de liens est attendu. `cargo +esp clippy` échoue déjà avec 22 erreurs `large_stack_frames` sur `main` : la branche n'en ajoute aucune.
- Valeurs de la spec : durée 600 s, une requête HTTPS toutes les 15 s, un relevé du tas toutes les 100 ms, une ligne de journal toutes les 60 s. Aucun seuil de mémoire.
- Le firmware passe en version `0.4.0`. La table de partitions ne change pas.
- Textes de l'écran en français, exactement : bouton « Essai 10 min » ; refus « Essai indisponible (nlms) », « Mise à jour en cours », « Wi-Fi non connecté », « Téléphone BLE non connecté » ; boutons « Arrêter » et « Fermer » ; titres « Essai : M:SS » (temps restant), « Essai réussi », « Essai échoué », « Essai interrompu ».
- La tâche audio et l'executor des entrées restent en priorité 1. Rien de l'essai ne tourne en priorité 1 ou plus.
- Code et commentaires en anglais. Un commit par tâche, terminé par `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Chaque fonction reste sous une complexité de 10.
- Skill `quality-gates` (serveur skills du broker) : crapper au seuil 10 et dryer au seuil 0,8 sur les fichiers touchés en fin de tâche, mutator sur `soak_logic.rs` à la tâche 5.

## Review Focus

1. Un essai arrêté avant la fin avec une erreur déjà comptée affiche « Essai échoué », pas « interrompu » : l'échec prime (tâche 1, test `failure_wins_over_interruption`).
2. Une requête refusée parce que la tâche réseau est occupée (recherche automatique de mise à jour) compte comme « sautée » et ne fait pas échouer l'essai (tâche 1, test `skipped_request_keeps_pass` ; tâche 2, `soak_request`).
3. Un incident audio ou une perte Wi-Fi survenus avant le lancement ne comptent pas : les compteurs partent d'une base relevée au lancement (tâche 1, test `counters_are_deltas_from_start`).
4. Un téléphone qui se déconnecte puis se reconnecte compte une seule déconnexion, et l'état « connecté » répété ne compte rien (tâche 1, test `ble_counts_falling_edges_only`).
5. Le volume 0 au lancement passe à 1 pour l'essai, et le volume d'origine revient à la fin, que l'essai finisse seul ou par « Arrêter » (tâche 1, test `test_volume_lifts_zero` ; tâche 3, restitution dans `finish`).

---

### Task 1: Logique pure de l'essai, dépendance et version

**Files:**
- Create: `src/bin/main/soak_logic.rs`, avec ses tests dans le fichier.
- Modify: `Cargo.toml`, `Cargo.lock`, `src/bin/main.rs` (déclaration `#[path = "main/soak_logic.rs"] mod soak_logic;`).

**Interfaces:**
- Produces, dans `soak_logic.rs` :
  - `pub const DURATION_MS: u64 = 600_000;`, `pub const REQUEST_PERIOD_MS: u64 = 15_000;`, `pub const SAMPLE_MS: u64 = 100;`, `pub const LOG_PERIOD_MS: u64 = 60_000;`
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Refusal { Nlms, UpdateBusy, WifiNotReady, PhoneNotConnected }` avec `pub fn text(self) -> &'static str` (les quatre textes de refus des contraintes globales, dans cet ordre).
  - `pub fn check_start(nlms: bool, update_busy: bool, wifi_ready: bool, ble_connected: bool) -> Result<(), Refusal>` : premier refus dans l'ordre de l'énumération.
  - `pub fn test_volume(current: u8) -> u8` : 0 donne 1, toute autre valeur reste.
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Outcome { Ok, Failed, Skipped }`
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Verdict { Running, Passed, Failed, Interrupted }`
  - `#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)] pub struct Counters { pub wifi_losses: u32, pub https_ok: u32, pub https_failed: u32, pub https_skipped: u32, pub ble_drops: u32, pub audio_cycles: u32, pub audio_errors: u32 }`
  - `#[derive(Clone, Copy, PartialEq, Debug)] pub struct Soak { pub counters: Counters, pub min_free: [usize; 2], pub min_fps: Option<f32>, … }` (champs privés : instant de départ, bases Wi-Fi et audio, dernier état BLE, arrêt demandé, refus audio du côté de l'essai) avec :
    - `pub fn new(now_ms: u64, wifi_losses: u32, audio_incidents: u32) -> Soak` : `min_free = [usize::MAX; 2]`, BLE supposé connecté.
    - `pub fn observe_wifi(&mut self, total_losses: u32)` et `pub fn observe_audio(&mut self, total_incidents: u32)` : compteur = total moins la base, en saturant ; `audio_errors` ajoute aussi les refus notés par `audio_refused`.
    - `pub fn audio_refused(&mut self)` : un cycle que l'essai n'a pas pu lancer ou qui n'a pas fini dans son délai.
    - `pub fn observe_ble(&mut self, connected: bool)` : compte chaque passage de connecté à non connecté.
    - `pub fn observe_heap(&mut self, free: [usize; 2])` et `pub fn observe_fps(&mut self, fps: f32)` : minimums.
    - `pub fn record_request(&mut self, outcome: Outcome)` et `pub fn cycle_done(&mut self)`.
    - `pub fn stop(&mut self)`, `pub fn remaining_ms(&self, now_ms: u64) -> u64`.
    - `pub fn verdict(&self, now_ms: u64) -> Verdict` : `Failed` dès que `wifi_losses`, `ble_drops` ou `audio_errors` est non nul ; sinon `Passed` si la durée est atteinte ; sinon `Interrupted` si l'arrêt est demandé ; sinon `Running`. `https_failed` et `https_skipped` ne changent pas le verdict.
    - `pub fn finished(&self, now_ms: u64) -> bool` : verdict différent de `Running`.

- [ ] **Step 1: Créer la branche** `phase-14-coex` depuis `main`.
- [ ] **Step 2: Écrire les tests qui échouent** dans `soak_logic.rs` :
  - `start_refusals_in_order` : `check_start(true, true, false, false) == Err(Refusal::Nlms)`, `check_start(false, true, false, false) == Err(UpdateBusy)`, `check_start(false, false, false, true) == Err(WifiNotReady)`, `check_start(false, false, true, false) == Err(PhoneNotConnected)`, `check_start(false, false, true, true) == Ok(())`, et les quatre `text()` exacts.
  - `test_volume_lifts_zero` : `test_volume(0) == 1`, `test_volume(1) == 1`, `test_volume(4) == 4`.
  - `counters_are_deltas_from_start` : `Soak::new(0, 3, 7)`, puis `observe_wifi(3)` et `observe_audio(7)` laissent 0 ; `observe_wifi(4)` donne `wifi_losses == 1` ; `observe_audio(6)` donne 0.
  - `ble_counts_falling_edges_only` : `observe_ble(true)` ×2, `false`, `false`, `true`, `false` donnent `ble_drops == 2`.
  - `heap_and_fps_keep_minimum` : `observe_heap([500, 20_000])`, `([700, 18_000])` donnent `[500, 18_000]` ; `min_fps` vaut `None` puis `Some(19.5)` après `observe_fps(21.0)` et `observe_fps(19.5)`.
  - `passes_after_duration` : sans incident, `verdict(599_999) == Running`, `verdict(600_000) == Passed`, `remaining_ms(590_000) == 10_000`, `remaining_ms(700_000) == 0`.
  - `skipped_request_keeps_pass` : `record_request(Skipped)` et `record_request(Failed)` comptent 1 chacun, et `verdict(600_000) == Passed`.
  - `stop_interrupts` : `stop()` à 60 s donne `verdict(60_000) == Interrupted` et `finished(60_000)`.
  - `failure_wins_over_interruption` : `audio_refused()` puis `stop()` donnent `Failed`, de même avec `observe_ble(false)` seul, même avant la fin.
- [ ] **Step 3: Lancer les tests.** Expected : échec de compilation, éléments absents.
- [ ] **Step 4: Implémenter** les interfaces ci-dessus.
- [ ] **Step 5: Relancer les tests.** Expected : tous passent.
- [ ] **Step 6: `Cargo.toml`** : `version = "0.4.0"`, feature `internal-heap-stats` ajoutée à `esp-alloc`. Déclarer le module dans `main.rs`, puis `cargo +esp build`. Expected : réussite ; un avertissement de code inutilisé est toléré jusqu'à la tâche 4.
- [ ] **Step 7: Commit** `Add the pure soak test logic and heap stats, version 0.4.0`.

### Task 2: Compteurs d'incidents audio et réseau, requête d'heure de l'essai

**Files:**
- Modify: `src/bin/main/audio.rs`, `src/bin/main/net.rs`.

**Interfaces:**
- Consumes : `soak_logic::Outcome`.
- Produces, dans `audio.rs` : `pub fn incidents() -> u32` (lu d'un `static INCIDENTS: AtomicU32`, `Relaxed`) et `pub fn mic_state() -> Option<mic::State>`.
- Produces, dans `net.rs` : `pub fn link_losses() -> u32` (`static LINK_LOSSES: AtomicU32`), `pub fn busy() -> bool` (valeur de `BUSY`), `pub async fn soak_request() -> Outcome`, et la variante `Command::SoakTime`.

- [ ] **Step 1: Incidents audio.** Ajouter une fonction privée `incident()` qui incrémente `INCIDENTS`, appelée à côté de chacune de ces lignes de journal, qui restent : `tone rejected: not ready`, `tone rejected: mic busy`, `tone rejected: queue full` (dans `request`), `ES7210: discarded capture after DMA fault`, `ES7210: capture stalled`, `ES7210: RX DMA failed`, `clip DMA failed to start`, `clip DMA late or failed before playback`, `clip {channel:?} stopped: {reason}` (relecture coupée, dont « refill timeout » ; compter l'incident même quand le volume vaut 0 et que la ligne n'est pas écrite), `clip {channel:?} DMA failed`, `tone expired before fill`, `tone expired before TX`, `tone TX start failed`, `tone TX rejected`, `tone TX stopped`, `tone TX wait failed`. Le refus `tone rejected: muted` n'est pas un incident. Les erreurs d'initialisation (lignes 196 à 280, 355, 373) non plus.
- [ ] **Step 2: Perte d'association.** Dans `Control::run`, branche `Trigger::LinkLost`, incrémenter `LINK_LOSSES` avant le `dispatch`.
- [ ] **Step 3: Commande `SoakTime`.** `joinable` l'accepte, `time_ok_for` exige `Status::Ready`. Dans `Control::command`, elle appelle une méthode `soak_time(&mut self) -> bool` qui fait la même requête que `fetch_time` (même délai `REQUEST_TIMEOUT`, même `https_time::fetch_unix`), appelle `https_time::set_clock` en cas de succès, journalise comme `fetch_time` avec le préfixe `Soak: `, et ne touche ni à `phase`, ni à `deadline`, ni à `dispatch`. Le résultat part dans `static SOAK_TIME: Signal<CriticalSectionRawMutex, bool>`.
- [ ] **Step 4: `soak_request`.** Si `request(Command::SoakTime)` rend `false`, rendre `Outcome::Skipped` ; sinon `SOAK_TIME.reset()` avant l'envoi, attendre `SOAK_TIME.wait()` et rendre `Ok` ou `Failed`.
- [ ] **Step 5: Vérifier** les quatre compilations et les tests hôte des modules purs existants (`net_state.rs`, `ota_logic.rs`, `mic.rs`, `tone.rs`, `ble_logic.rs`, `volume.rs`, `frame_stats.rs`). Expected : tout passe, `net_state.rs` inchangé.
- [ ] **Step 6: Commit** `Count audio incidents and link losses, add the soak time request`.

### Task 3: Tâche de l'essai

**Files:**
- Create: `src/bin/main/soak.rs`.
- Modify: `src/bin/main.rs` (déclaration du module et `soak::spawn(spawner)` juste après `net::start`).

**Interfaces:**
- Consumes : `soak_logic::*`, `audio::{incidents, mic_state, press, release, request}`, `net::{link_losses, busy, status, soak_request, Status}`, `ble::status`, `BleStatus::Connected`, `volume::{get, set}`.
- Produces : `pub fn spawn(spawner: Spawner)`, `pub fn start() -> Result<(), Refusal>`, `pub fn stop()`, `pub fn snapshot() -> Option<(Soak, u64)>` (l'essai courant ou le dernier fini, avec l'instant présent en ms pour `verdict` et `remaining_ms`), `pub fn clear()` (efface le dernier essai fini), `pub fn observe_fps(fps: f32)` (sans effet hors essai).

- [ ] **Step 1: État partagé.** `static SOAK: Mutex<CriticalSectionRawMutex, Cell<Option<Soak>>>`, `static START: Signal<CriticalSectionRawMutex, ()>`. `start` appelle `check_start(cfg!(feature = "nlms"), net::busy() || essai en cours, net::status() == Status::Ready, ble::status() == BleStatus::Connected)`, puis crée `Soak::new(now, net::link_losses(), audio::incidents())` et signale `START`.
- [ ] **Step 2: Tâche `soak_task`.** Elle attend `START`, mémorise le volume d'origine, applique `volume::set(test_volume(origine))`, journalise `Soak: started` avec `esp_alloc::HEAP.stats().max_usage`, puis joint trois branches jusqu'à `finished` :
  - **Relevés** toutes les `SAMPLE_MS` : `observe_heap` avec le `free` des régions du tas dont les capacités contiennent `MemoryCapability::Internal`, dans l'ordre de `region_stats` ; `observe_ble`, `observe_wifi`, `observe_audio`. Toutes les `LOG_PERIOD_MS`, une ligne `Soak: t=…s wifi_losses=… https=ok/failed/skipped ble_drops=… audio=cycles/errors min_free=[…, …] min_fps=…`.
  - **Réseau** : `record_request(soak_request().await)`, puis attente de `REQUEST_PERIOD_MS` depuis le début de la requête.
  - **Audio** : `press()` (refus : `audio_refused`), attente que `mic_state()` vaille `Some(State::Waiting)` en 7 s au plus, `release()`, attente de `Some(State::Idle)` en 20 s au plus, `request(volume::get())`, attente de 1 s, `cycle_done`. Un délai dépassé appelle `audio_refused`, puis `audio::cancel()` et une attente du retour à `Idle`.
- [ ] **Step 3: Fin (`finish`).** Rendre le volume d'origine par `volume::set`, journaliser le résumé `Soak: verdict=… duration=…s` avec les compteurs, les deux minimums, `max_usage` au départ et à la fin, et la phrase `heap sampled every 100 ms: shorter peaks may be missed`. Le `Soak` fini reste dans `SOAK` jusqu'à `clear`.
- [ ] **Step 4: Vérifier** les quatre compilations. Expected : réussite.
- [ ] **Step 5: Commit** `Add the soak test task`.

### Task 4: Écran d'essai et branchement dans la boucle Slint

**Files:**
- Modify: `ui/phase3.slint`, `src/bin/main.rs`.

**Interfaces:**
- Consumes : `soak::{start, stop, snapshot, clear, observe_fps}`, `Refusal::text`, `Verdict`.

- [ ] **Step 1: Slint.** Ajouter à `Phase3` : `in property <string> soak-notice;`, `in property <string> soak-title;`, `in property <string> soak-lines;`, `in property <bool> soak-running;`, `callback soak-start();`, `callback soak-stop();`, `callback soak-close();`. Écran 3 : un `WifiButton` « Essai 10 min » (x 151 px, y 300 px, 164 × 34 px) et un `Text` pour `soak-notice` (y 268 px, hauteur 20 px, 14 px). Nouvel écran `screen == 4` : titre, lignes, un point qui tourne en continu sur un cercle tant que `soak-running` est vrai (position calculée à partir de `animation-tick()`, pour forcer un rendu à chaque image), et un bouton unique « Arrêter » ou « Fermer » selon `soak-running`.
- [ ] **Step 2: Rust.** Ajouter `Screen::Soak` (valeur 4) à l'énumération des écrans de `main.rs`. « Essai 10 min » appelle `soak::start` : en cas de refus, `soak-notice` prend `Refusal::text` et l'écran reste 3 ; sinon `soak-notice` se vide et l'écran passe à 4. « Arrêter » appelle `soak::stop`. « Fermer » appelle `soak::clear` et revient à l'écran 3. Chaque image, la boucle lit `soak::snapshot()` et écrit titre, lignes et `soak-running` seulement s'ils changent. Les lignes, une par compteur : `Wi-Fi : {wifi_losses} perte`, `HTTPS : {ok} ok, {failed} échec, {skipped} sautée`, `BLE : {ble_drops} déconnexion`, `Audio : {cycles} cycles, {errors} erreur`, `Mémoire libre min : {a} / {b} o`, `Images/s min : {fps:.1}` (ou `—`). Dans `run_slint`, chaque `FrameReport` appelle aussi `soak::observe_fps(report.fps as f32)`. `install-enabled` vaut `false` pendant un essai.
- [ ] **Step 3: Vérifier** toutes les compilations, le formatage, et les tests hôte de `soak_logic.rs` et des modules purs existants. Expected : tout passe, sans nouvel avertissement.
- [ ] **Step 4: Commit** `Show the soak test screen and wire it into the Slint loop`.

### Task 5: Barrières qualité et relecture

- [ ] **Step 1: Barrières** du skill `quality-gates` : crapper (seuil 10) et dryer (seuil 0,8) sur `soak_logic.rs`, `soak.rs`, `audio.rs`, `net.rs` et `main.rs` ; mutator sur `soak_logic.rs`. Un mutant survivant non équivalent ajoute un test.
- [ ] **Step 2: Commit** des corrections éventuelles, `Raise the soak test to the quality gates`.
- [ ] **Step 3: Relecture** de toute la branche par un agent Opus (effort medium) avant tout flash, puis corrections dans un commit séparé, points mineurs compris.

### Task 6: Validation sur la carte et clôture

Chaque flash et chaque publication attend l'accord explicite de supergeoff.

- [ ] **Step 1: Flash USB** de la version 0.4.0 (`cargo +esp run --release`, runner de `.cargo/config.toml`), après accord.
- [ ] **Step 2: Dérouler la validation de la spec** : démarrage normal ; refus sans téléphone ; essai complet avec nRF Connect connecté, verdict « Essai réussi » ; lecture du volume et recherche de mise à jour après l'essai ; second essai arrêté au bout d'une minute, verdict « Essai interrompu ».
- [ ] **Step 3: Reporter dans les Findings**, section Phase 14 : lignes par minute et résumé, minimums des deux régions, `max_usage` au départ et à la fin, plus basse cadence, taille de l'image release. Présenter le minimum de mémoire à supergeoff pour la décision du jalon.
- [ ] **Step 4: Fusion dans `main`** et push, après accord. Commenter la carte Kaneo de la phase. Publier la release v0.4.0 seulement si supergeoff le décide.
- [ ] **Step 5: Archiver ce plan** dans `docs/archive/2026-12-21-coexistence-phase-14.md`.
