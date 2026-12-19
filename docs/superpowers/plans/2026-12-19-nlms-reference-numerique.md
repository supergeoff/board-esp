# Digital NLMS Reference Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Mesurer sur l’ESP32-S3 l’atténuation et la durée du NLMS avec le motif TX numérique plutôt qu’avec le créneau 3.

**Architecture:** Le module d’analyse régénère le motif PCM avec le niveau fixé par la requête et choisit un décalage commun depuis les micros. Le rapport est produit comme avant, après l’arrêt du DMA.

**Tech Stack:** Rust `no_std`, esp-hal, Embassy.

**Spec:** `docs/phases/2026-12-19-nlms-reference-numerique.md`

## Global Constraints

- TDM 4 créneaux à 16 bits et 16 kHz, avec une prise de 640 ms.
- Il n’y a aucun changement des gains, délais de capture, tampons ou indicateurs de défaut DMA, et le firmware normal conserve son comportement.
- Une prise rejetée ne produit aucun rapport d’atténuation ou de durée. Le flash exige un accord distinct.

## Review Focus

- Une voie 3 muette ou écrêtée n’empêche plus le calcul.
- Le niveau utilisé pour régénérer le motif ne peut pas diverger de celui déjà émis.
- Un pic proche de la fin de la période et deux délais différents ne provoquent pas de dépassement d’indice.
- La seconde moitié ne modifie pas le décalage choisi sur la première.
- Un défaut DMA avant ou après l’arrêt ne produit jamais de résultat.

### Task 1: Regenerate and align the digital reference

**Files:** `src/bin/main/nlms.rs` et `src/bin/main/audio/experiment.rs`. Le banc simulé sous `~/dev/board-esp-design/` vérifie l’ordre des opérations sans carte.

**Interfaces:** `analyze(data: &[u8], level: u8, now: impl FnMut() -> u64) -> Result<Report, Fault>` garde les quatre statistiques de créneaux et expose le retard de recalage dans le rapport. `report(data: &[u8], level: u8)` reçoit `request.level` uniquement après succès.

- [ ] Écrire `digital_reference_ignores_slot_three` : deux échos décalés et inversés issus de `probe(index, 1)`, voie 3 écrêtée ou muette, et `assert!(energy.raw > 100.0 * energy.residual)` pour les deux micros. Écrire le cas de bouclage de phase (`lag=253`, puis 256 modulo pour les indices), le niveau zéro qui rejette le motif, et la seconde moitié remplacée par un autre décalage qui ne doit pas modifier celui choisi. Conserver les assertions sur la troncature, les micros invalides, la fenêtre d’énergie et les 64 blocs chronométrés.
- [ ] Exécuter `bash ~/dev/board-esp-design/host-tests.sh src/bin/main/nlms.rs` et observer l’échec attendu du test de référence numérique avant modification.
- [ ] Régénérer une période avec `probe(i, level)`, corréler les deux micros sur la première moitié, puis passer au filtre les échantillons de la période au décalage commun retenu. Choisir le plus fort `|r|` éligible, A en cas d’égalité, et centrer le pic au coefficient 32 (indices 0 à 63). Tester les deux sens pour un écart de 24 échantillons. Alimenter les diagnostics de la seconde moitié avec le même motif. Transmettre le niveau figé et tracer la référence numérique après les contrôles DMA.
- [ ] Relancer les tests hôte et `bash ~/dev/board-esp-design/nlms-sim.sh`. Les tests de transfert restent verts et aucun rapport ne sort pour les prises rejetées. Vérifier aussi `check10-refill.sh`, `check10-beep.sh`, le formatage et `git diff --check`; mesurer la couverture, la complexité, les doublons et les mutations sur les fichiers modifiés.
- [ ] Exécuter `cargo +esp build --locked --offline --release`, puis la même commande avec `--features nlms`. Après copie du candidat hors dépôt, vérifier que seule la variante d’essai contient la nouvelle trace et `gap_us=`, puis calculer son SHA-256. Faire relire les changements avant le commit local.

### Task 2: Confirm both DMA links are idle before analysis

**Files:** `src/bin/main/audio/experiment.rs` et le banc local `~/dev/board-esp-design/nlms-sim.rs`.

- [ ] Injecter une erreur RX ou TX pendant l’arrêt et bloquer chaque lien séparément. `bash ~/dev/board-esp-design/nlms-sim.sh` doit échouer sur `assert!(!REPORTED.get())`. Vérifier aussi un arrêt différé sans erreur et le mute pendant l’attente.
- [ ] Lire les deux bits PARK du canal 1 dans `dma_idle() -> (bool, bool)`. Appeler `confirm_stop(epoch: u32) -> Result<(), CaptureError>` de façon asynchrone après une prise complète. Vérifier sans délai, puis toutes les 2 ms avant la limite stricte `STALL`. Relire les défauts et le mute avant de valider. Préserver les diagnostics des prises déjà rejetées.
- [ ] Relancer les quatre suites et les deux builds comme à la tâche 1, contrôler les traces, le SHA-256 et la revue, puis effectuer un commit local distinct.

## Essai sur carte, après accord séparé

Laisser le câble USB branché, flasher et vérifier l’image et le démarrage. Dans le calme, jouer le motif une fois à 1/4 avec la carte immobile. Lire le décalage, le niveau, les dB par micro et les durées des blocs, ou le motif exact d’un rejet. Consigner les mesures dans Findings et le suivi dans PER-36.
