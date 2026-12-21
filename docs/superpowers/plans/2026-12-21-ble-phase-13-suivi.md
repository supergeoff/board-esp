# Suivi de la phase 13 : points mineurs après le test sur la carte

Ce plan corrige les points mineurs relevés pendant la validation de la v0.3.0 sur la carte, puis
publie la v0.3.1 pour que la carte s'installe la mise à jour par Wi-Fi. La spec de référence reste
`docs/phases/2026-12-21-ble-phase-13.md`.

## Contraintes

- Dossier : `<dossier-du-depot>`,
  branche `phase-13-suivi`.
- Git : `export GIT_DIR=$HOME/dev/board-esp.git GIT_WORK_TREE="$PWD"` depuis la racine, puis
  `git -c core.bare=false …`. Committer par chemin. Ne jamais indexer `.git-before-per-34/`,
  `.superpowers/`, `.metrics/` ni `target/`.
- Compilation : `export PATH="$HOME/.rustup/toolchains/esp/xtensa-esp-elf/esp-16.1.0_20260609/xtensa-esp-elf/bin:$PATH" CARGO_TARGET_DIR=$HOME/.cache/board-esp-mac-build`,
  puis `cargo +esp build`, `cargo +esp build --release`, `cargo +esp build --features nlms`,
  `cargo +esp build --features ota-broken`, `cargo +esp fmt -- --check`. Chaque compilation ne doit
  produire que l'avertissement RWX du lieur. `cargo +esp clippy` échoue déjà avec 22 erreurs
  `large_stack_frames` sur `main` : le suivi n'en ajoute aucune.
- Tests hôte : `rustc +1.100.1 --edition 2024 --test <fichier> -o <scratch>/x && <scratch>/x --test-threads=1`
  pour chaque module pur de `src/bin/main/` qui a des tests.
- Interdit à l'implémenteur : flasher, pousser, fusionner, publier une release.

## Constat qui ne demande pas de correctif

Au premier démarrage de la v0.3.0, le Wi-Fi a échoué six fois avec `NoAccessPointFound`. Le réseau
enregistré était alors « <reseau-wifi> », absent de l'endroit du test. Après l'enregistrement du réseau
<reseau-wifi> sur la carte, un redémarrage de la même v0.3.0 rejoint le Wi-Fi en 4 043 ms avec le BLE
actif. Le BLE n'était donc pas en cause. Les Findings sont corrigés en conséquence.

La pile de `main` n'a pas débordé au spawn de la tâche BLE (environ 7 Kio) : rien à changer.

## Tâche unique : quatre corrections

1. **Réglages radio de l'exemple coex.** L'exemple `embassy_coex` d'esp-hal, référence de la spec,
   règle le Wi-Fi en `PowerSaveMode::Minimum` et active le modem sleep du contrôleur BLE.
   - `src/bin/main/net.rs`, `start` : juste après `WifiController::new`, appeler
     `controller.set_power_saving(PowerSaveMode::Minimum)`. Un `Err` est journalisé en `warn!` et
     n'arrête rien. Le commentaire cite l'exemple coex.
   - `src/bin/main/ble.rs`, `start` : créer le connecteur avec
     `esp_radio::ble::Config::default().with_modem_sleep(true)`.
2. **Reprise du runner BLE.** `run_host` ne doit plus s'arrêter sur une erreur : il journalise
   l'erreur, passe à `BleStatus::Failed`, attend `RETRY_DELAY` puis relance `runner.run()`, en boucle.
   Le runner de trouble 0.8.0 refait un `Reset` du contrôleur à chaque appel de `run`. Mettre à jour
   les commentaires qui décrivent l'arrêt définitif.
3. **Ligne d'état BLE hors de portée du disque.** Le disque descend jusqu'à y 167 px quand la carte
   penche au maximum (`tilt.rs`, borne de 34 px). Dans `ui/phase3.slint`, écran principal : le texte
   des compteurs BOOT et PWR passe à une hauteur de 32 px (y 112 à 144), et la ligne `ble-text` passe à
   y 144 px, avec une hauteur de 22 px (fin à 166 px). Rien d'autre ne bouge.
4. **Version 0.3.1** dans `Cargo.toml` (et `Cargo.lock`, mis à jour par la compilation).

Message de commit attendu : un commit par point ou un seul commit, au choix de l'implémenteur, chacun
avec sa ligne d'attribution.

## Validation sur la carte (session principale, avec l'accord de supergeoff)

1. PR de `phase-13-suivi` vers `main`, fusion, puis release v0.3.1 par `scripts/release.sh --yes`.
2. La v0.3.0 de la carte trouve la v0.3.1, la télécharge et redémarre dessus. Le journal série doit
   montrer « OTA: 0.3.1 waits for its self-test », puis le verdict valide, le Wi-Fi rejoint au
   démarrage et l'hôte BLE initialisé.
3. nRF Connect lit et écrit encore le volume, et la ligne BLE reste lisible quand la carte penche.
4. Les Findings gagnent un paragraphe de suivi, PER-39 est commentée puis close, et ce plan est
   archivé dans `docs/archive/`.
