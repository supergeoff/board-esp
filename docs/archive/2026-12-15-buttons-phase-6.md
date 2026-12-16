# BOOT and PWR Phase 6 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Chaque appui physique confirmé déclenche un événement dans Slint et incrémente le bon compteur sur la Waveshare 1.75C.

**Architecture:** Le thread prioritaire existant peut interrompre le transfert QSPI bloquant. Deux futurs Embassy y attendent les niveaux GPIO indépendamment et déposent uniquement les appuis dans une file distincte du tactile. Seule la boucle Slint met à jour les compteurs avant le rendu.

**Tech Stack:** Rust 2024 `no_std`, esp-hal 1.3.0, esp-rtos 0.5.0, embassy-executor 0.10.0, embassy-futures 0.1.2, embassy-time 0.5.2, embassy-sync 0.8.0, Slint 1.19.1.

**Spec:** [docs/superpowers/specs/2026-12-15-buttons-phase-6-design.md](../superpowers/specs/2026-12-15-buttons-phase-6-design.md)

## Global Constraints

- La branche `phase-6-buttons` reprend la phase 5 (`924fdae`). Ne pas modifier les dépendances, `vendor/`, le Master, le bus I²C, la gestion de l’alimentation ni le transfert QSPI.
- BOOT utilise GPIO0 actif bas. PWR utilise GPIO3 avec une polarité provisoire opposée au repos mesuré au démarrage, boutons relâchés. Aucune interrogation périodique au repos.
- L’anti-rebond initial vaut 20 ms dans les deux sens. Le maintien ne répète pas l’appui. Ne pas gérer les gestes multiples ni les actions longues.
- La cible tactile, le marqueur, le disque animé et la télémétrie AXP2101 toutes les 5 s restent actifs. Chaque flash et chaque push nécessitent un accord distinct.
- Dans Git Bash, à la racine du worktree, préparer les commandes suivantes :

```bash
out="$HOME/.cache/waveshare-phase6-tools"; mkdir -p "$out"
host() { local exe="$out/$(basename "$1" .rs).exe"; rustc +stable --edition 2024 --test "$1" -o "$exe" && "$exe" --quiet; }
build() { cargo +esp build --locked --release --target-dir "$HOME/.cache/waveshare-poc"; }
```

## Review Focus

1. Un contact revenu au repos pendant les 20 ms ne produit pas d’appui.
2. Un rebond au relâchement ne réarme pas prématurément le bouton maintenu.
3. PWR doit compter à l’enfoncement, que le repos soit haut ou bas.
4. Un maintien de BOOT ne doit pas empêcher un appui sur PWR.
5. Deux appuis en attente du rendu ne doivent ni se remplacer ni perturber le tactile.

---

### Task 1: Confirmer les changements de niveau

**Files:** Créer `src/bin/main/button.rs` avec ses tests hôte.

**Interfaces:** Le module consomme des niveaux logiques (`true` = haut). Il expose `pub struct Button`, `pub enum Transition { Press, Release }`, `pub fn new(idle_high: bool) -> Self`, `pub fn target_high(&self) -> bool` et `pub fn confirm(&mut self, high: bool) -> Option<Transition>` sur `Button`. Le pilote de la tâche 2 assure la temporisation.

- [x] Écrire ces quatre tests indépendants avec `use super::{Button, Transition::*};`. Chaque appel à `confirm` représente la relecture après l’attente, pas le premier front.

```rust
// bounce_returns_to_idle
let mut boot = Button::new(true);
assert!(!boot.target_high());
assert_eq!(boot.confirm(true), None);
assert_eq!(boot.confirm(false), Some(Press));

// hold_and_release_bounce
let mut boot = Button::new(true);
assert_eq!(boot.confirm(false), Some(Press));
assert!(boot.target_high());
assert_eq!(boot.confirm(false), None);
assert_eq!(boot.confirm(true), Some(Release));
assert_eq!(boot.confirm(true), None);
assert_eq!(boot.confirm(false), Some(Press));

// either_pwr_polarity
for idle in [false, true] {
    let mut pwr = Button::new(idle);
    assert_eq!(pwr.confirm(idle), None);
    assert_eq!(pwr.target_high(), !idle);
    assert_eq!(pwr.confirm(!idle), Some(Press));
    assert_eq!(pwr.confirm(idle), Some(Release));
}

// independent_inputs
let (mut boot, mut pwr) = (Button::new(true), Button::new(false));
assert_eq!(boot.confirm(false), Some(Press));
assert_eq!(pwr.confirm(true), Some(Press));
assert_eq!(pwr.confirm(false), Some(Release));
assert_eq!(boot.confirm(false), None);
assert_eq!(boot.confirm(true), Some(Release));
```

- [x] Lancer `host src/bin/main/button.rs` et vérifier que les types manquent.
- [x] Implémenter les signatures ci-dessus. Initialiser le dernier niveau confirmé au repos, attendre son opposé et ignorer les relectures inchangées. Dériver `Debug, PartialEq, Eq` sur `Transition`.
- [x] Relancer `host src/bin/main/button.rs` et vérifier quatre succès.
- [x] Exécuter `git add -- src/bin/main/button.rs && git diff --cached --check && git commit -m 'Confirm independent button press and release transitions'`.

### Task 2: Relier les interruptions aux compteurs Slint

**Files:** Modifier `src/bin/main.rs` et `ui/phase3.slint`. Réutiliser `src/bin/main/button.rs` sans changer le pilote tactile.

**Interfaces:** Dans `main.rs`, importer `button::{Button, Transition}` et définir `enum Key { Boot, Pwr }` (`Copy, Clone, Debug`), `static BUTTON_EVENTS: Channel<CriticalSectionRawMutex, Key, 8>`, `async fn watch_button(mut pin: Input<'static>, key: Key)`, `async fn read_buttons(boot: Input<'static>, pwr: Input<'static>)` et `fn drain_button_events(ui: &Phase3)`. Slint génère les accesseurs Rust `get_boot_count() -> i32`, `set_boot_count(i32)` et leurs équivalents pour PWR.

- [x] Déclarer `#[path = "main/button.rs"] mod button;`, `Key` et `BUTTON_EVENTS` initialisé avec `Channel::new()`. Dans `run_slint`, appeler `drain_button_events(&ui)` juste après `drain_touch_events(&ui)`. Consommer au plus huit événements avec `try_receive()` et incrémenter uniquement la propriété concernée via `saturating_add(1)`.
- [x] Lancer `build` et vérifier l’échec sur les accesseurs absents de `Phase3`.
- [x] Dans `ui/phase3.slint`, ajouter `in property <int> boot-count: 0;` et `in property <int> pwr-count: 0;`. Centrer « BOOT : 3    PWR : 2 » avec les valeurs dynamiques dans un `Text` blanc de 340 × 40 px en (63, 112), sans zone interactive. Conserver le composant `Phase3` et les éléments existants.
- [x] Remplacer `start_i2c_tasks` par `fn start_io_tasks(i2c: Option<I2c<'static, Blocking>>, reset: GPIO2<'static>, irq: GPIO11<'static>, boot: GPIO0<'static>, pwr: GPIO3<'static>)`. Démarrer le même thread, au même niveau de priorité, même si la configuration I²C échoue. Conserver les erreurs existantes et réserver l’initialisation du bus et de ses deux tâches au cas `Some`. Lancer séparément la tâche Embassy `read_buttons` avec deux `Input::new` et `InputConfig::default()` ; tracer tout échec d’allocation sans arrêter les autres tâches.
- [x] Dans `read_buttons`, exécuter les deux `watch_button` avec `embassy_futures::join::join`. Au début de chaque `watch_button`, lire une seule fois `let initial_high = pin.is_high();` et journaliser ce niveau. Construire `Button::new(true)` pour BOOT et `Button::new(initial_high)` pour PWR. Attendre `wait_for_high()` ou `wait_for_low()` selon `target_high()`, sans annuler l’attente de l’autre bouton. Après `Timer::after_millis(20).await`, relire `pin.is_high()` et appeler `confirm`. Tracer la touche, le niveau et chaque transition confirmée. Seul `Press` fait `BUTTON_EVENTS.send(key).await`. Ne pas utiliser de `Signal` qui écraserait un appui en attente.
- [x] Exécuter les contrôles ci-dessous. Attendre 37 tests hôte réussis, un ELF Xtensa et aucune différence dans les fichiers protégés.

```bash
set -e
for f in src/axp2101.rs src/bin/main/{button,touch,frame_stats,framebuffer}.rs vendor/esp-hal-co5300/host-tests/waveshare_1_75c.rs; do host "$f"; done
BOARD_BUS_TEST_OUT="$out/board-bus-test.exe" bash "$HOME/.cache/waveshare-phase5-tools/board-bus-test.sh"
build
git diff --check
git diff --exit-code 924fdae -- Cargo.toml Cargo.lock vendor/ src/axp2101.rs src/bin/main/{touch,board_bus,frame_stats,framebuffer}.rs
```

- [x] Appliquer `quality-gates` aux changements. Distinguer la couverture hôte de la validation sur carte et documenter les limites du POC sans refondre le code transitoire pour son seul score CRAP.
- [x] Exécuter `git add -- src/bin/main.rs ui/phase3.slint && git diff --cached --check && git commit -m 'Deliver BOOT and PWR presses to the Slint counters'`. Faire relire la branche selon la méthode retenue, puis relancer les contrôles après toute correction.

Les commits `2db57ed` et `4583b81` ont été relus sans défaut bloquant. Les 37 tests hôte passent, la cible Xtensa compile en release et les fichiers protégés sont inchangés. `Button::confirm` couvre 100 % de ses lignes (CRAP 3) ; les trois mutants du module sont tués et `dryer` ne trouve pas de doublon. Le CRAP hôte dépasse le seuil sur `start_io_tasks` (72) et `watch_button` (56), que les tests hôte n’exécutent pas. La validation sur carte doit encore confirmer GPIO3, le délai de 20 ms et la coexistence avec les autres entrées. Une file pleine conserve les événements déjà reçus, mais les transitions physiques suivantes d’un bouton bloqué ne sont pas mises en mémoire.

### Résultats matériels du 16 décembre 2026

Le firmware `4583b81` a été flashé sur COM3 après accord. Son SHA-256 est `1a199518a3b8db3914a7a1025db048a0e616cafe5b4c2c7f8360165cd38ee542`. supergeoff confirme que les essais fonctionnent et que l’écran affiche BOOT 13 et PWR 16, soit les nombres d’appuis dans le journal. Le journal montre un maintien de BOOT pendant lequel PWR réagit, puis des appuis rapprochés distincts. GPIO3 est haut à l’appui et bas au relâchement de PWR. Le journal a enregistré des lectures tactiles, environ 36 à 39 FPS pendant les gestes et des relevés AXP2101 successifs sans erreur observée. Les zéros au démarrage et les étapes intermédiaires 10/10 et 12/12 n’ont pas été relevés individuellement. La capture de démarrage n’a pas conservé les niveaux initiaux.

### Validation matérielle après autorisation séparée

- [ ] Calculer `sha256sum "$HOME/.cache/waveshare-poc/xtensa-esp32s3-none-elf/release/board-esp"`. Identifier le port de la Waveshare, présenter l’empreinte et le remplacement du firmware de phase 5. Attendre l’accord avant le flash.
- [ ] Démarrer boutons relâchés. Vérifier les deux zéros sur l’écran rond de 466 × 466 px, les niveaux de repos dans le journal et l’absence d’appui spontané. Comparer les dix appuis brefs alternés par touche aux transitions et à l’affichage : `BOOT : 10    PWR : 10`. Vérifier que PWR compte dès l’enfoncement. Si GPIO3 ne distingue pas les états, conserver la trace et suspendre l’essai sans écrire sur le PMIC.
- [ ] Après démarrage, maintenir BOOT puis appuyer brièvement sur PWR pendant ce maintien. Attendre `11 / 11` et aucun incrément au relâchement. Ne jamais maintenir PWR. Pendant le rendu, presser brièvement les deux boutons ensemble et vérifier `12 / 12` et deux événements distincts dans le journal. Ne pas déduire de l’affichage seul que les deux événements ont attendu le même rendu.
- [ ] Pendant les gestes, vérifier la cible tactile, le marqueur et le disque animé. Relever les FPS et trois mesures AXP2101 consécutives espacées d’environ 5 s sans erreur I²C.
- [ ] Après validation seulement, consigner les résultats et limites dans le plan, ajuster le lien de la spec, déplacer le plan dans `docs/archive/2026-12-15-buttons-phase-6.md` et mettre à jour PER-32.
