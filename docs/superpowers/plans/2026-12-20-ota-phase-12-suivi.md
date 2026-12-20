# Phase 12, suivi : corrections après le test sur la carte

Spec de référence : `docs/phases/2026-12-20-ota-phase-12.md`. Ce plan règle les points restés ouverts
après la validation sur la carte du 20 décembre 2026 (relectures Opus et essais).

## Contraintes communes

- Dépôt : `<dossier-du-depot>`
  (le chemin contient des espaces). Git : `export GIT_DIR=$HOME/dev/board-esp.git GIT_WORK_TREE="<dépôt>"`,
  puis `git -c core.bare=false …`. Branche de travail : `phase-12-suivi`, créée depuis `main`.
- Interdit : flasher la carte, pousser, publier une release, toucher `.git-before-per-34/`, committer
  `.superpowers/`, `.metrics/` ou `target/`.
- Logique pure : TDD (test rouge, puis code, puis refactor), tests hôte avec
  `rustc +1.100.1 --edition 2024 --test src/bin/main/<f>.rs -o <scratch>/x && <scratch>/x`.
- Firmware : `export PATH="$HOME/.rustup/toolchains/esp/xtensa-esp-elf/esp-16.1.0_20260609/xtensa-esp-elf/bin:$PATH" CARGO_TARGET_DIR=$HOME/.cache/board-esp-mac-build`,
  puis `cargo +esp build`, `cargo +esp build --release`, `cargo +esp build --features ota-broken`,
  `cargo +esp build --features nlms` et `cargo +esp fmt -- --check`. Seul l'avertissement RWX de
  l'éditeur de liens est attendu.
- Code et commentaires en anglais, textes de l'écran en français. Un commit par tâche, terminé par
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Skill `quality-gates` (serveur skills du broker) : crapper au seuil 10 et dryer au seuil 0,8 sur les
  fichiers touchés en fin de tâche.

## Tâche A : logique pure (`ota_logic.rs`, `release.rs`)

1. **Version d'une image.** `ota_logic::app_version(image: &[u8]) -> Option<(u16, u16, u16)>` lit le
   descripteur d'application d'une image ESP (en-tête de 24 octets, en-tête de segment de 8 octets,
   puis `esp_app_desc_t` à l'offset 0x20 : magic `0xABCD5432` en petit-boutiste sur 4 octets, puis
   version en chaîne C de 32 octets à l'offset 0x20 + 16). Elle rend `None` si le magic diffère ou si
   la chaîne n'est pas une version `x.y.z`.
2. **Release annulée.** `UpdateState` gagne `Rejected((u16, u16, u16))`. `latest_line` écrit alors
   « Version x.y.z annulée », `installable` rend faux et `progress_line` rend une ligne vide sans échec.
3. **Nouvelle recherche après un échec.** Constante `CHECK_RETRY_SECS = 600`. `self_test_step` reçoit
   l'instant de la prochaine recherche autorisée (`check_at: Option<u64>` en secondes, `None` = pas
   encore faite) à la place de `checked: bool`, et rend `check` vrai quand l'heure est connue et que
   `check_at` vaut `None` ou est atteint. `wake_at` prend aussi `check_at` (en microsecondes) en compte.
4. **Installation pendant l'autotest.** `installable` reçoit en plus `pending: bool` et rend faux quand
   l'image en cours attend son autotest.
5. **Version du firmware à la compilation.** `release.rs` gagne `pub const fn parse_const(text: &str) -> Option<Version>`,
   qui accepte la même forme que `Version::parse`, sans dépendre de `digits`. Un test vérifie que les
   deux fonctions donnent le même résultat sur un jeu d'entrées valides et invalides.
6. **Zéros de tête.** `Version::parse` (et `parse_const`) refuse un champ qui commence par `0` et compte
   plus d'un chiffre (`v0.02.1`, `v00.2.1`).

Chaque point a ses tests hôte. Les fonctions publiques existantes gardent leur comportement, hors des
changements décrits.

## Tâche B : scripts (`scripts/release.sh`, `bootloader/build.sh`, `bootloader/README.md`)

1. `release.sh` trouve la chaîne Xtensa par motif (`$HOME/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin`,
   la plus récente en tri de version) et s'arrête avec un message clair si aucune n'existe.
2. `release.sh` lance `git fetch --quiet origin` avant de vérifier qu'une branche distante contient le
   commit, pour ne pas se fier à des références périmées.
3. `build.sh` fige l'image par son empreinte :
   `docker.io/espressif/idf:v6.1@sha256:81893c71bb5e570088901f21def8684c25cd2a9020281bd01b843a7655edb18c`.
   Le README dit comment mettre à jour cette empreinte.
4. Avec docker (et non podman), les fichiers créés dans le conteneur appartiennent à root : le script
   rend leur propriété à l'utilisateur à la fin du conteneur (`chown -R <uid>:<gid> /work`).

Vérification : `bash -n` sur les deux scripts, `scripts/release.sh --dry-run` qui compile et s'arrête
avant la publication (il peut refuser l'étiquette existante, ce qui suffit à tester le début).

## Tâche C : câblage dans le firmware (`ota.rs`, `net.rs`, `main.rs`, `https.rs`, `Cargo.toml`)

Après la tâche A.

1. **Release annulée non proposée.** Sur `BootReport::RolledBack`, `read_boot` lit les 256 premiers
   octets du slot annulé (celui que `otadata` sélectionne et qui ne tourne pas) et en tire sa version
   avec `app_version`. `BootInfo` gagne `rejected: Option<Version>`. `check` compare la release à cette
   version : égale, elle n'est pas proposée (`UpdateStatus::Rejected`, journal
   « OTA: release x.y.z was rolled back, not offered »). Une release plus récente reste proposée.
2. **Nouvelle recherche.** `Control` remplace `checked` par `check_at`. Une recherche automatique réussie
   pose `check_at` à « jamais » pour ce démarrage ; un échec le pose à maintenant + `CHECK_RETRY_SECS`.
   La recherche automatique pose `BUSY` pendant qu'elle tourne, comme une commande.
3. **Bouton Installer.** L'écran passe `pending` à `installable` (`BootReport::PendingVerify` en cours).
4. **Chien de garde pendant l'autotest.** Quand l'image attend son autotest, le firmware arme le RWDT
   (`esp_hal::rtc_cntl::Rtc`, étape 0, action `ResetSystem`) à `VERIFY_SECS + 30` s, et le désarme
   dès que `Valid` est écrit. Un blocage sans panique redémarre donc la carte, et le bootloader revient
   à l'image précédente. Hors autotest, rien ne change.
5. **Version à la compilation.** `current_version()` devient
   `const CURRENT: Version = match release::parse_const(env!("CARGO_PKG_VERSION")) { Some(v) => v, None => panic!(…) }`,
   si bien qu'une version invalide échoue à la compilation. `BOOT` démarre avec `CURRENT` au lieu de
   0.0.0.
6. **Complexité.** `ota::stage` est découpé en fonctions de complexité inférieure ou égale à 10.
7. **Mesures.** L'installation journalise la durée du téléchargement et le nombre d'octets
   (« OTA: downloaded N bytes in T ms »), et le verdict journalise le temps écoulé depuis le démarrage
   (« OTA: self-test verdict written (valid: …) after S s »).
8. **Petits points.**
   - Remettre `refused` à `None` quand on ouvre ou quitte l'écran Mise à jour.
   - Appeler `socket.abort()` quand une lecture dépasse son délai.
   - Ne reconstruire le modèle de la liste qu'au changement de texte, pas à chaque pourcentage.
   - Ajouter un commentaire sur la dépendance au tick de 1 MHz.
   - Mentionner `passed` dans la doc de `after_dispatch`.
   - Commenter la fenêtre où `otadata` désigne déjà le nouveau slot avant l'écriture de `New`.
   - Corriger le commentaire de `Cargo.toml` sur `overflow-checks` : le bootloader initialise
     `otadata` au premier démarrage, et ce réglage reste une protection.

Hors de ce plan : la fragilité de l'ordre des noms du certificat de release-assets tient à
embedded-tls, qui ne garde que trois noms. Elle reste notée dans Findings.
