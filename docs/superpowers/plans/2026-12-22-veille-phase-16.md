# Veille Phase 16 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** La carte affiche sa batterie, entre en veille profonde par un bouton ou après deux minutes d'inactivité, se réveille au toucher, par BOOT ou par PWR, et sa consommation en veille est comparée à celle d'un programme C équivalent.

**Architecture:** Un module pur `power_logic.rs` porte les décisions (textes de batterie, blocages, délai) et se teste sur le Mac. Un module `power.rs` porte l'état partagé et la séquence de veille, que la boucle Slint lance depuis l'exécuteur principal. Une tâche du thread d'entrées coupe l'IMU et ALDO1, et la tâche de contrôle du réseau écrit les sauvegardes en attente quand on le lui demande, même pendant une attente du Wi-Fi.

**Tech Stack:** Rust 2024 `no_std`, esp-hal 1.3.0 (`LowPower`, `WakeupConfig`), embassy, Slint 1.19.1 ; ESP-IDF 6.1 en conteneur pour la référence C.

**Spec:** [Phase 16 : batterie et veille](../../phases/2026-12-22-veille-phase-16.md)

## Global Constraints

- Dépôt : `<dossier-du-depot>` (le chemin contient des espaces). Git : `export GIT_DIR=$HOME/dev/board-esp.git GIT_WORK_TREE="<dossier-du-depot>"`. Branche de travail : `phase-16-veille`, déjà créée. Committer par chemin : `git add -- <chemins> && git commit -m "…" -- <chemins>`.
- Interdit aux agents : flasher la carte, pousser, fusionner, publier, contourner un hook avec `--no-verify`, modifier `.git`. Chaque flash demande un accord distinct de supergeoff (tâches 3 et 7).
- Le dépôt est public : aucun chemin absolu, nom de personne, adresse, nom de réseau ni lien privé dans un fichier ou un message de commit.
- Logique pure : TDD, avec `rustc +1.100.1 --edition 2024 --test <fichier>.rs -o <scratch>/x && <scratch>/x --test-threads=1`. Un module pur n'importe que `core`.
- Firmware : `export PATH="$HOME/.rustup/toolchains/esp/xtensa-esp-elf/esp-16.1.0_20260609/xtensa-esp-elf/bin:$PATH" CARGO_TARGET_DIR=$HOME/.cache/board-esp-mac-build`. « Les quatre compilations » désigne `cargo +esp build`, `cargo +esp build --release`, `cargo +esp build --features nlms` et `cargo +esp build --features ota-broken`, suivies de `cargo +esp fmt -- --check`. Seul l'avertissement RWX de l'éditeur de liens est attendu. `cargo +esp clippy` échoue déjà avec des erreurs `large_stack_frames` sur `main` : la branche n'en ajoute aucune.
- Version `0.6.0`. La table de partitions ne change pas.
- Valeurs de la spec : veille automatique après 120 000 ms ; attente du repos des broches de 5 s au plus ; répétition du journal de réveil 10 s après le démarrage ; ALDO1 est le bit 0 du registre 0x90.
- Broches : tactile GPIO 11 (réveil au niveau bas, tirage interne vers le haut), BOOT GPIO 0 (bas), PWR GPIO 3 (haut). Sorties verrouillées : GPIO 2 haut et GPIO 1 haut. GPIO 46 est mis au niveau bas avant la veille, puis la résistance externe R31 (10 kΩ vers la masse) garde l'amplificateur éteint.
- Textes de l'écran en français, exactement ceux des tests. Chaque nouveau caractère s'ajoute à une liste de glyphes cachée de `ui/phase3.slint`.
- Code et commentaires en anglais. Un commit par tâche au moins, terminé par `Co-Authored-By: Claude Code <noreply@anthropic.com>`. Chaque fonction reste sous une complexité de 10.

## Review Focus

1. Débrancher l'USB après une longue inactivité n'éteint pas l'écran aussitôt : le délai de deux minutes part du débranchement (tâche 1, test `usb_restarts_the_delay`).
2. Un bouton encore enfoncé au démarrage ne change pas le volume, et l'appui suivant fonctionne (tâche 1, test `held_at_start_is_not_a_press`).
3. Une demande de veille pendant l'écriture d'un enregistrement ne le perd pas : l'écriture finit avant que la tâche de contrôle s'arrête (tâche 4, étape 2).
4. Des événements tactiles s'accumulent quand Slint s'arrête. La file pleine bloquerait `read_touch`, et le signal du tactile pourrait rester bas : l'attente du repos vide donc les files (tâche 2, étape 4).
5. Une lecture I2C en échec affiche « Batterie inconnue », sans déclencher ni empêcher la veille : la décision garde la dernière mesure réussie (tâche 1, test `unknown_battery_text` ; tâche 5, étape 1).

---

### Task 1: Logique pure, AXP2101 et boutons

**Files:**
- Create: `src/bin/main/power_logic.rs`, avec ses tests.
- Modify: `src/axp2101.rs`, `src/bin/main/button.rs`, `src/bin/main.rs` (déclaration du module, `watch_button`), `Cargo.toml` et `Cargo.lock` (version `0.6.0`).

**Interfaces:**
- Produces, dans `axp2101.rs` :
  - `Telemetry` gagne `pub usb_present: bool` (registre 0x00, bit 5) et `pub flow: Flow`, avec `pub enum Flow { Standby, Charging, Discharging, Unknown }` (registre 0x01, bits 6 et 5 : 00, 01, 10, 11). Ces champs viennent des lectures existantes, sans nouvelle transaction. Le texte de `Display` ne change pas.
  - `Error::Write { register: u8, source: E }`.
  - `pub async fn set_aldo1<E>(transport: &mut impl AsyncFnMut(u8, &[u8], &mut [u8]) -> Result<(), E>, on: bool) -> Result<bool, Error<E>>` : lit 0x90, n'écrit que si le bit 0 doit changer, garde les autres bits, rend `true` si une écriture a eu lieu. L'écriture passe par le même transport, avec un tampon de lecture vide : un transport reçoit donc un tampon vide pour une écriture simple, et l'appelant la traduit en `write`.
- Produces, dans `button.rs` : `pub fn starting(idle_high: bool, high: bool) -> Button`, qui part du niveau lu. `Button::new` reste pour les tests existants s'il sert encore, sinon il disparaît.
- Produces, dans `power_logic.rs` :
  - `pub enum Battery { Unknown, Absent, Present { percent: u8, charging: bool } }` et `pub struct BatteryText`, tampon sans allocation avec `pub fn as_str(&self) -> &str`, rendu par `pub fn battery_text(battery: Battery) -> BatteryText`.
  - `pub enum Blocker { Update, SelfTest, Recording, Playback, Soak, Connecting }` avec `pub fn text(self) -> &'static str`.
  - `pub struct Activity { pub update: bool, pub self_test: bool, pub recording: bool, pub playback: bool, pub soak: bool, pub connecting: bool }` et `pub fn blocker(activity: Activity) -> Option<Blocker>`, dans l'ordre des champs.
  - `pub const IDLE_MS: u64 = 120_000;` et `pub struct IdleTimer` avec `pub const fn new() -> Self` et `pub fn step(&mut self, now_ms: u64, active: bool, blocked: bool, on_battery: bool) -> bool` : rend `true` quand `IDLE_MS` se sont écoulées depuis le dernier passage où `active`, `blocked` ou `!on_battery` était vrai. Le premier appel démarre le délai.

- [ ] **Step 1: Écrire les tests de `axp2101.rs`**, avec le `script` existant étendu aux écritures : `status_decodes_usb_and_flow` (0x00 = `0x28` et 0x01 = `0x23` donnent USB présent, batterie présente, `Charging`, `ConstantVoltage` ; 0x01 = `0x45` donne `Discharging`, `Stopped`) ; `aldo1_off_keeps_other_bits` (lecture `0xbf`, écriture `[0x90, 0xbe]`, résultat `true`) ; `aldo1_on_keeps_other_bits` (lecture `0x80`, écriture `[0x90, 0x81]`) ; `aldo1_unchanged_writes_nothing` (lecture `0x01`, `on` vrai, résultat `false`) ; `aldo1_write_fault_is_reported` (`Error::Write { register: 0x90, .. }`).
- [ ] **Step 2: Écrire le test `held_at_start_is_not_a_press` de `button.rs`** : `Button::starting(false, true)` rend `None` à `confirm(true)`, `Some(Release)` à `confirm(false)`, puis `Some(Press)` à `confirm(true)`. Même cas pour BOOT, avec les niveaux inversés.
- [ ] **Step 3: Écrire les tests de `power_logic.rs`** : `battery_texts` (« Batterie 87 % », « Batterie 100 %, en charge », « Batterie 0 % », « Sans batterie ») ; `unknown_battery_text` (« Batterie inconnue ») ; `each_blocker_has_its_text` (« Mise à jour en cours », « Autotest en cours », « Enregistrement en cours », « Lecture en cours », « Essai en cours », « Connexion Wi-Fi en cours ») ; `nothing_blocks_when_idle` ; `first_blocker_wins` ; `sleeps_after_two_minutes` (`false` à 119 999 ms, `true` à 120 000 ms) ; `activity_restarts_the_delay` ; `end_of_blocker_restarts_the_delay` ; `usb_restarts_the_delay`.
- [ ] **Step 4: Lancer les trois fichiers.** Attendu : échec de compilation sur les symboles absents.
- [ ] **Step 5: Implémenter, et adapter `watch_button`** : le repos vaut `true` pour BOOT et `false` pour PWR, et le bouton naît par `Button::starting(repos, pin.is_high())`. Passer la version à `0.6.0`.
- [ ] **Step 6: Relancer les tests, puis les quatre compilations.** Attendu : réussite.
- [ ] **Step 7: Committer** (`Add the battery and sleep decisions`).

### Task 2: Séquence de veille et bouton « Veille »

**Files:**
- Create: `src/bin/main/power.rs`.
- Modify: `src/bin/main.rs`, `src/bin/main/audio.rs` (`init_codec`), `ui/phase3.slint`, `Cargo.toml` (`critical-section = "=1.2.0"`, version déjà dans `Cargo.lock`).

**Interfaces:**
- Consumes : `axp2101::set_aldo1`, `Button::starting`.
- Produces, dans `power.rs` :
  - `pub async fn bus_task(device: Device)`, tâche embassy lancée dans le thread d'entrées. Elle attend le signal d'arrêt, met l'IMU en arrêt, coupe ALDO1, puis signale la fin. IMU : chercher WHO_AM_I (registre 0x00) égal à `0x05` à 0x6B puis à 0x6A, écrire `0x00` dans CTRL7 (0x08), puis mettre à 1 le bit 0 de CTRL1 (0x02) par lecture et réécriture. Un échec est journalisé et n'arrête pas la séquence.
  - `pub async fn enter(lpwr: LPWR<'static>) -> !`, décrite à l'étape 4.
  - `pub fn request()` et `pub fn requested() -> bool` : demande de veille posée par l'écran et lue par la boucle Slint.
  - `pub fn record_wake(pin: Option<&'static str>)`, `pub fn first_frame(now_ms: u64)` et la tâche `pub async fn report_wake()`.

- [ ] **Step 1: Configurer GPIO 11 avec `Pull::Up` dans `start_io_tasks`, y lancer `bus_task`, et enregistrer la cause du réveil** avec `Input::caused_wakeup()` sur les trois broches (« touch », « BOOT », « PWR »).
- [ ] **Step 2: Rétablir ALDO1 au début d'`init_codec`** : `set_aldo1(…, true)`, puis 10 ms d'attente si une écriture a eu lieu. Un échec est journalisé, et le contrôle `tone::powered` existant coupe alors l'audio.
- [ ] **Step 3: Journaliser le réveil.** La ligne `Wake: pin=<nom ou none>, first frame at <n> ms` est écrite à la première image, puis répétée par `report_wake` 10 s après le démarrage.
- [ ] **Step 4: Écrire `enter`.** Dans l'ordre :
  1. Signaler `bus_task` et attendre sa fin 1 s au plus.
  2. Créer les trois entrées de réveil par `steal()` et `Input::new`, avec `Pull::Up` pour GPIO 11. Un commentaire `SAFETY` explique que les tâches qui possèdent ces broches n'écrivent rien et que le programme s'arrête ici.
  3. Attendre que les trois broches soient au repos pendant 50 ms de suite, en vidant `TOUCH_EVENTS` et `BUTTON_EVENTS` à chaque passage de 10 ms. Après 5 s, journaliser les broches fautives et appeler `software_reset()`.
  4. Mettre GPIO 46 au niveau bas, puis verrouiller GPIO 1 et GPIO 2 par les registres, car leurs `Output` appartiennent à d'autres tâches et une nouvelle création relâcherait brièvement les lignes de réinitialisation : `LPWR::regs().pad_hold()` avec `touch_pad1` et `touch_pad2` à 1. C'est ce que fait `set_pad_hold`. Les `Output::new` du démarrage suivant libèrent ces verrous.
  5. Dans `critical_section::with` : appliquer `WakeupConfig::default().with_low_power_path(true)` à chaque entrée, appeler `listen` avec `Event::LowLevel` (GPIO 11 et GPIO 0) ou `Event::HighLevel` (GPIO 3), puis `LowPower::new(lpwr).sleep_deep_with_rejection(RtcSleepConfig::deep())`. Sans cette section, le gestionnaire d'interruption asynchrone des broches retirerait l'écoute avant la veille.
  6. Si l'appel revient, appeler `software_reset()`.

  La radio n'a pas d'arrêt à part : l'entrée en veille d'esp-hal coupe son alimentation, et un refus de la veille passe de toute façon par un redémarrage.
- [ ] **Step 5: Brancher la boucle Slint.** Quand `requested()` est vrai, `run_slint` rend la main ; un code hors de `run_slint` appelle `display_off`, `sleep_in`, puis `enter`. Une erreur de l'écran est journalisée et n'arrête pas la séquence. Le `match` autour de `run_slint` distingue la veille d'un échec de démarrage de Slint.
- [ ] **Step 6: Ajouter le bouton « Veille » à l'écran Mise à jour.** « Essai 10 min » passe à x 68, largeur 160 ; « Veille » prend x 238, largeur 160 ; les deux restent à y 300, hauteur 34. Rappel Slint `sleep()`, relié à `WifiScreen::sleep()`, qui appelle `power::request()` si l'écran est `Screen::Update`.
- [ ] **Step 7: Lancer les quatre compilations.** Attendu : réussite.
- [ ] **Step 8: Committer** (`Put the board into deep sleep and wake it by touch, BOOT or PWR`), puis faire relire les tâches 1 et 2 par un agent avant le premier flash.

### Task 3: Essai du réveil sur la carte

Cette tâche se fait avec supergeoff, après son accord pour le flash.

- [ ] **Step 1: Vérifier la connexion avec `espflash board-info`, puis flasher en `--release` par USB** avec tous les arguments du `runner` de `.cargo/config.toml`. Attendu dans le journal : `Wake: pin=none`, son et enregistrement disponibles.
- [ ] **Step 2: Demander à supergeoff un appui sur « Veille », puis un toucher.** Attendu : l'écran s'éteint, le port USB disparaît, puis la carte redémarre avec `Wake: pin=touch` et une ligne ALDO1 rétabli.
- [ ] **Step 3: Même geste avec BOOT, puis avec PWR.** Attendu : `pin=BOOT` puis `pin=PWR`, sans passage en mode de flash et sans changement de volume.
- [ ] **Step 4: Décider.** Si les trois réveils passent, continuer. Si le toucher ne réveille pas la carte alors que les sorties sont verrouillées, arrêter la phase et revenir devant supergeoff avec le journal.

### Task 4: Sauvegardes avant la veille et blocages

**Files:**
- Modify: `src/bin/main/net.rs`, `src/bin/main/persist.rs`, `src/bin/main/audio.rs`, `src/bin/main/power.rs`, `src/bin/main.rs`.

**Interfaces:**
- Consumes : `power_logic::{Activity, Blocker, blocker}`.
- Produces :
  - `net.rs` : `pub enum Work { Join, Update }` et `pub fn work() -> Option<Work>`. `request` le pose quand il accepte `Connect` (`Join`), `CheckUpdate` ou `Install` (`Update`), `auto_check` pose `Update`, et la fin de la commande l'efface, au même endroit que `BUSY`. `pub async fn prepare_sleep()` demande les sauvegardes et attend leur fin 15 s au plus ; elle rend la main aussitôt si `RUNNING` est faux.
  - `persist.rs` : `pub async fn job_done()`, qui attend la fin du travail de flash en cours, suivi par un booléen que `Control::job` pose et retire.
  - `audio.rs` : `pub fn tone_active() -> bool`, vrai dès que `request` met un bip en file et jusqu'à la fin de son traitement dans `playback`, refus compris.
  - `power.rs` : `pub fn current_blocker() -> Option<Blocker>`, et `request()` devient `pub fn request() -> Result<(), Blocker>`.

- [ ] **Step 1: Écrire `current_blocker`.** `update` = `net::work() == Some(Update)` ou `ota::status()` parmi `Checking`, `Downloading`, `Verifying`, `Restarting` ; `self_test` = `ota::awaiting_verdict()` ; `recording` = micro en `Recording` ou `Waiting` ; `playback` = micro en `PlayingA` ou `PlayingB`, `persist::replay_pending()`, `audio::tone_active()`, ou campagne `nlms` en cours ; `soak` = `soak::active()` ; `connecting` = `net::work() == Some(Join)`.
- [ ] **Step 2: Rendre la tâche de contrôle interruptible.** Dans `Control::run`, la lecture des identifiants, `read_boot`, `boot_volume` et `check_storage` restent hors de la course. Le `dispatch` de démarrage et la boucle passent dans une fonction `serve`, mise en course avec `select` contre une branche placée en premier, qui attend la demande de veille puis `persist::job_done()`. Quand cette branche gagne, `serve` est abandonnée avec son attente du Wi-Fi, puis `flush_jobs` s'exécute, la fin est signalée et la tâche ne fait plus rien. Le `select` continue de faire avancer `serve` pendant `job_done` : une écriture commencée se termine donc.
- [ ] **Step 3: Appeler `net::prepare_sleep()` avant l'extinction de l'écran.** Un dépassement des 15 s est journalisé et n'empêche pas la veille.
- [ ] **Step 4: Afficher le refus.** `WifiScreen::sleep()` écrit `Blocker::text()` dans la ligne de `soak_notice`, renommée `action_notice` puisqu'elle sert aux deux boutons, et l'efface après une demande acceptée. Les glyphes des six textes entrent dans une liste cachée.
- [ ] **Step 5: Lancer les tests hôte et les quatre compilations.** Attendu : réussite.
- [ ] **Step 6: Committer** (`Save pending data before sleep and refuse to sleep during work`).

### Task 5: Batterie à l'écran et veille automatique

**Files:**
- Modify: `src/bin/main.rs`, `src/bin/main/power.rs`, `ui/phase3.slint`.

**Interfaces:**
- Consumes : `Telemetry::{usb_present, flow}`, `power_logic::{Battery, battery_text, IdleTimer}`, `power::current_blocker`.
- Produces, dans `power.rs` : `pub fn publish(sample: Option<&Telemetry>)`, `pub fn battery() -> Battery` et `pub fn on_battery() -> bool`. Propriété Slint `battery-text`.

- [ ] **Step 1: Publier la mesure.** `poll_axp2101` appelle `publish(Some(…))` après une lecture réussie et `publish(None)` après un échec, y compris l'échec de `probe`. `None` donne `Battery::Unknown` et laisse `on_battery` inchangé. `on_battery` vaut faux au démarrage, puis « batterie présente et USB absent ». `charging` vaut `flow == Charging`.
- [ ] **Step 2: Afficher la ligne sur l'écran principal** : x 133, y 22, largeur 200, hauteur 18, police 14 px, centrée. Elle n'est réécrite que si l'état change. Les glyphes entrent dans une liste cachée.
- [ ] **Step 3: Brancher `IdleTimer` dans la boucle Slint.** `drain_touch_events` et `drain_button_events` rendent vrai quand elles ont traité un événement. Quand `step` rend vrai, la boucle demande la veille par `power::request()`.
- [ ] **Step 4: Lancer les tests hôte et les quatre compilations.** Attendu : réussite.
- [ ] **Step 5: Lancer `quality-gates`** (skill du broker) : crapper au seuil 10 et dryer au seuil 0,8 sur les fichiers touchés, mutator sur `power_logic.rs`. Corriger jusqu'à passer.
- [ ] **Step 6: Committer** (`Show the battery and sleep after two idle minutes`).

### Task 6: Référence C

**Files:**
- Create: `reference-c/veille/CMakeLists.txt`, `reference-c/veille/main/CMakeLists.txt`, `reference-c/veille/main/veille.c`, `reference-c/veille/sdkconfig.defaults`, `reference-c/veille/build.sh`, `reference-c/veille/README.md`.
- Modify: `.gitignore` (dossier de compilation et `sdkconfig` généré).

**Interfaces:**
- Produces : `reference-c/veille/build/veille.bin`, image d'application à écrire à `0x20000`.

- [ ] **Step 1: Écrire `build.sh`** sur le modèle de `bootloader/build.sh`, avec la même image et la même empreinte. `sdkconfig.defaults` : cible `esp32s3`, flash de 16 Mo en mode DIO, console `USB_SERIAL_JTAG`, table de partitions du dépôt.
- [ ] **Step 2: Écrire `veille.c`**, qui met la carte dans l'état de la tâche 2 :
  1. Amplificateur GPIO 46 bas.
  2. Écran : impulsion basse de 10 ms sur GPIO 1, 150 ms d'attente, puis `0x11` (120 ms), `0x28` et `0x10` (120 ms), envoyés en SPI par GPIO 38 (horloge), 12 (sélection) et 4 (donnée), avec l'en-tête `0x02, 0x00, <commande>, 0x00`.
  3. Tactile : impulsion basse de 10 ms sur GPIO 2, puis 150 ms d'attente, et aucune commande de veille.
  4. I2C sur GPIO 15 et 14 à 100 kHz : IMU et ALDO1 comme `bus_task`. L'IMU garde son oscillateur éteint après une veille : remettre d'abord à 0 le bit 0 de CTRL1, attendre 5 ms, puis l'arrêter.
  5. 10 s après le démarrage : `rtc_gpio_hold_en` sur GPIO 1 et 2, tirage RTC vers le haut sur GPIO 11, `ext1` au niveau bas sur GPIO 0 et 11, `ext0` au niveau haut sur GPIO 3, puis `esp_deep_sleep_start`. Au démarrage, le programme libère d'abord ces verrous et journalise la cause du réveil.
- [ ] **Step 3: Compiler.** Attendu : `veille.bin` existe et `espflash` n'est pas appelé. Le README donne la commande de compilation, la commande d'écriture et le mode de veille par défaut de chaque plateforme.
- [ ] **Step 4: Committer** (`Add the C reference for the sleep current`), puis faire relire toute la branche par un agent (`requesting-code-review`) et traiter ses remarques.

### Task 7: Validation, mesures et clôture

Chaque flash attend un accord explicite de supergeoff, donné pour cette étape.

- [ ] **Step 1: Flasher le firmware complet par USB, comme à la tâche 3.** supergeoff règle le volume, fait une courte prise, appuie aussitôt sur « Veille », puis réveille la carte une fois par chaque moyen. Attendu : volume conservé, « Relire » joue la prise, ligne de batterie juste, trois lignes `Wake`.
- [ ] **Step 2: Mesure Rust.** USB débranché, multimètre en série sur la batterie, calibre en milliampères sans en changer. La carte s'endort seule après deux minutes, et supergeoff lit le courant une minute plus tard. Noter aussi le calibre, sa résolution et la tension de la batterie.
- [ ] **Step 3: Mesure C.** Écrire `veille.bin` avec `espflash write-bin 0x20000`, après `espflash erase-parts otadata --partition-table partitions.csv`. `nvs` et `storage` ne sont pas touchés. Même mesure, même batterie.
- [ ] **Step 4: Reflasher le firmware Rust**, et vérifier que le Wi-Fi, le volume et l'enregistrement sont toujours là.
- [ ] **Step 5: Reporter dans les Findings** les deux courants, ou la limite du calibre si la lecture est en dessous, le calibre et sa résolution, les deux tensions, le temps jusqu'à la première image, la hausse de taille du firmware en `--release` depuis la 0.5.1, et la différence de mode de veille entre les deux plateformes.
- [ ] **Step 6: Commenter la carte Kaneo**, puis, après accord de supergeoff, fusionner dans `main` et déplacer ce plan dans `docs/archive/`.
