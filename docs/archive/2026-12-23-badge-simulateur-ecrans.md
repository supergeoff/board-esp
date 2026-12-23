# Écrans du badge dans le simulateur, plan de réalisation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** faire tourner le badge vocal complet dans une page du simulateur, avec un téléphone fictif, dans le style Stack UI.

**Architecture:** une machine à états pure (`model/src/badge/`) reçoit les boutons, les gestes et les messages du téléphone, et rend une vue et des messages à envoyer. Une scène Slint (`ui/badge.slint`) affiche cette vue. `board-web` ajoute un téléphone fictif et une page `badge.html`, à côté de la page de démonstration.

**Tech Stack:** Rust 1.100.1 `no_std` + `alloc`, Slint 1.19.1 (rendu logiciel), wasm-bindgen 0.2.130, HTML, CSS et JavaScript sans bibliothèque.

**Spec:** `docs/superpowers/specs/2026-12-22-badge-vocal-design.md` (gestes, pannes, style) et `docs/superpowers/specs/2026-12-23-badge-vocal-maquette.html` (dessin et textes exacts, validés).

**Hors de ce plan :** le relais Kotlin et les vraies réponses, qui ont leur propre plan ; les écrans de saisie du Wi-Fi et de mise à jour, repris à l'étape 4. Les réglages affichent seulement leur état, comme dans la maquette.

## Global Constraints

- Le travail se fait dans un worktree local, `~/dev/board-esp-badge`, branche `badge-simulateur`, créée depuis `main`. Rien n'est poussé sans l'accord de supergeoff.
- Le firmware et la page de démonstration gardent leur comportement. Le module du badge n'est compilé qu'avec la feature `badge` de `board-model`, activée par `board-web` seul.
- `model/src/badge/` reste `no_std` et ne dépend d'aucune nouvelle crate.
- Thème sombre seul sur le badge. Toute mesure Stack UI est multipliée par 1,6 : texte 15 → 24 px, zone à toucher 48 → 77 px. Aucune couleur hors des jetons, sauf le noir de la veille.
- Textes de l'écran en français, identiques à la maquette, sans emoji ni point d'exclamation.
- Aucun texte ni bouton n'est coupé par le bord rond.
- Le dépôt est public : aucune adresse de serveur, aucun chemin absolu, aucune donnée personnelle.
- Tests : trois commandes indépendantes, lancées en parallèle depuis un dossier hors du dépôt (sinon la cible du firmware s'applique), chacune avec son dossier de compilation. `$W` est le worktree.
  - `CARGO_TARGET_DIR=$HOME/.cache/board-esp-host-badge cargo +1.100.1 test --manifest-path $W/model/Cargo.toml --features std,badge`
  - `CARGO_TARGET_DIR=$HOME/.cache/board-esp-host cargo +1.100.1 test --manifest-path $W/model/Cargo.toml --features std`
  - `CARGO_TARGET_DIR=$HOME/.cache/board-esp-host-web cargo +1.100.1 test --manifest-path $W/board-web/Cargo.toml`
- Chaque commit finit par `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Review Focus

1. Une réponse contient un caractère absent de la police embarquée (emoji, flèche, espace insécable) : il est remplacé ou retiré, jamais affiché en carré vide. Tâche 4.
2. Une réponse arrive après l'annulation de la phrase ou après un changement de conversation : elle est ignorée. Tâche 2.
3. PWR est appuyé deux fois très vite, ou BOOT et PWR dans la même image : aucun état bloqué, et une prise sans parole n'est pas envoyée. Tâche 2.
4. Un titre de conversation très long ou vide : il est coupé à trois lignes, ou remplacé par « Sans titre ». Tâche 4.
5. Le téléphone revient pendant que « Téléphone introuvable » est affiché : la phrase abandonnée n'est pas renvoyée. Tâche 2.

## Fichiers

| Fichier | Rôle |
| --- | --- |
| `scripts/sync-stack-ui.sh` | Copier Stack UI depuis un clone. |
| `ui/stack-ui/` | Copie : `tokens.json`, `tokens.css`, `bundle.css`, `Figtree-Variable.ttf`, `OFL.txt`, `VERSION`. |
| `ui/stack_tokens.slint` | Couleurs, tailles et rayons du badge, dérivés de la copie. |
| `ui/badge.slint` | Scène du badge. |
| `model/src/badge/messages.rs` | Messages entre badge et téléphone. |
| `model/src/badge/state.rs` | Machine à états et vue. |
| `model/src/badge/gesture.rs` | Glissements, toucher et appui long. |
| `model/src/badge/text.rs` | Nettoyage des textes reçus. |
| `model/src/badge/app.rs` | Lien entre l'état et la scène. |
| `board-web/src/badge/phone.rs` | Téléphone fictif. |
| `board-web/src/badge/runtime.rs` | Boucle, dessin et veille. |
| `board-web/www/badge.html`, `badge.js`, `badge.css` | Page du simulateur. |

---

### Task 1: Copie de Stack UI et jetons Slint

**Files:**
- Create: `scripts/sync-stack-ui.sh`, `ui/stack-ui/*`, `ui/stack_tokens.slint`, `model/tests/stack_tokens.rs`

**Interfaces:**
- Produces: `export global Stack` dans `ui/stack_tokens.slint`. Couleurs du thème sombre nommées comme les jetons (`background`, `foreground`, `card`, `muted`, `muted-foreground`, `border`, `accent`, `accent-foreground`, `success`, `warning`, `warning-surface`, `destructive`, `destructive-surface`, `button-secondary-bg`, `button-danger-bg`, `button-danger-text`), rayons `radius-*`, tailles et graisses `<style>-size` et `<style>-weight` pour les styles de texte utilisés par la maquette (`title-page`, `title-section`, `title-modal`, `title-item`, `body`, `body-sm`, `caption`, `caption-strong`).

- [x] **Step 1:** écrire `sync-stack-ui.sh <clone>`. Il refuse un clone modifié, copie les six fichiers et écrit le commit court dans `VERSION`. Le lancer sur un clone au commit `44cf377`.
- [x] **Step 2:** écrire le test `slint_tokens_match_stack_ui`. Il lit `tokens.json`, suit les références `{gray-950}`, et compare chaque valeur du fichier Slint : couleur sombre égale, longueur égale à la valeur × 1,6 arrondie au pixel. Il échoue aussi si un jeton du fichier Slint n'existe pas dans la copie. Lecture par recherche de texte ou par `serde_json` en `dev-dependencies`.
- [x] **Step 3:** lancer le test. Attendu : échec, `ui/stack_tokens.slint` absent.
- [x] **Step 4:** écrire `ui/stack_tokens.slint`. Lancer le test. Attendu : réussite. Changer une couleur, constater l'échec, puis la remettre.
- [x] **Step 5:** commit `Copy Stack UI and derive the badge tokens`.

### Task 2: Parler, annuler, répondre

**Files:**
- Create: `model/src/badge/mod.rs`, `model/src/badge/messages.rs`, `model/src/badge/state.rs`
- Modify: `model/Cargo.toml` (feature `badge`), `model/src/lib.rs`
- Test: module `tests` de `state.rs`

**Interfaces:**
- Produces, dans `messages.rs` :

```rust
/// Numéro de la prise de parole. Une réponse qui porte un ancien numéro est ignorée.
pub type Turn = u32;

pub enum ToPhone {
    Start(Turn), Send(Turn), Discard(Turn), // PWR, PWR, BOOT
    Mute(Turn),                             // coupe la voix, ou la rend muette d'avance
    Replay,
    Select(String), NewConversation, AskMessages, ForgetPhone,
}

pub enum FromPhone {
    Link(bool),
    Phone { name: String, can_replay: bool },
    Current { id: Option<String>, title: String },
    Conversations(Vec<Conversation>),       // dix au plus
    Messages(Vec<Message>),                 // six au plus
    Understood(Turn, String),
    Answer { turn: Turn, text: String, cut: bool },
    Speaking(Turn, bool),
    Approval(Turn),
    Failed(Turn, Failure),
    CallClosed(Turn),                       // dernier Start reçu ; un ancien numéro est ignoré
    PairingCode(Option<u32>),
}

pub struct Conversation { pub id: String, pub title: String, pub when: String }
pub struct Message { pub mine: bool, pub text: String }
pub enum Failure { PhoneMissing, NoNetwork, LinkLost, VoiceUnavailable, NotUnderstood, ModelFailed, SessionExpired }
```

- Produces, dans `state.rs` :

```rust
pub enum Button { Pwr, Boot }
pub enum Effect { Phone(ToPhone), Beep }
pub enum Screen { Home, Listening, Working, Answer, Failure(Failure), Approval, Pairing, Conversations, Messages, Settings, Asleep }

impl Badge {
    pub fn new(now_ms: u64) -> Badge;
    pub fn button(&mut self, now_ms: u64, button: Button);
    pub fn phone(&mut self, now_ms: u64, message: FromPhone);
    pub fn level(&mut self, now_ms: u64, level: f32); // 0.0 à 1.0, parole à partir de SPEECH_LEVEL
    pub fn tick(&mut self, now_ms: u64);
    pub fn take_effect(&mut self) -> Option<Effect>;
    pub fn screen(&self) -> Screen;
}
```

Valeurs : `SILENCE_MS = 20_000`, `PHONE_TIMEOUT_MS = 10_000`, `CANCELLED_NOTE_MS = 3_000`, `SPEECH_LEVEL = 0.05`.

- [x] **Step 1:** écrire les tests, un par règle :

| Test | Assertions |
| --- | --- |
| `pwr_opens_then_sends` | PWR → `Listening`, effets `Beep`, `Start(1)`. Parole puis PWR → `Working`, effet `Send(1)`. |
| `a_silent_take_is_not_sent` | PWR, PWR sans parole → `Home`, effet `Discard(1)`, jamais `Send`. |
| `boot_discards_the_phrase` | En écoute, BOOT → `Home`, effet `Discard(1)`, mention « Phrase annulée » pendant 3 s. Un `Answer` du tour 1 est ignoré. |
| `boot_mutes_the_coming_answer` | En `Working`, BOOT → effet `Mute(1)`, écran inchangé. Un second BOOT n'émet rien. L'`Answer` s'affiche. |
| `boot_cuts_the_voice_then_starts_over` | `Answer`, `Speaking(1, true)`, BOOT → `Mute(1)`, écran `Answer`. BOOT → `NewConversation`, écran `Home`. |
| `boot_starts_over_from_any_idle_screen` | Depuis `Home`, `Failure` et `Approval` : `NewConversation`, écran `Home`. |
| `boot_does_nothing_while_pairing` | Aucun effet. |
| `pwr_interrupts_the_answer` | `Speaking(1, true)`, PWR → `Mute(1)`, `Start(2)`, écran `Listening`. |
| `forgotten_mic_closes` | 20 s sans parole : `Send` si une parole a été entendue, sinon `Discard`. |
| `missing_phone_drops_the_phrase` | Liaison absente 10 s après PWR → `Failure(PhoneMissing)`, effet `Discard`. Un `Link(true)` ensuite n'émet pas `Send`. |
| `lost_link_is_shown` | `Link(false)` pendant `Working` → `Failure(LinkLost)`. |
| `stale_turns_are_ignored` | `Understood`, `Answer`, `Failed` et `Speaking` d'un ancien tour ne changent rien. |
| `buttons_in_the_same_millisecond` | Toute suite de quatre appuis PWR ou BOOT au même instant laisse un état où PWR rouvre le micro en deux appuis au plus. |

- [x] **Step 2:** lancer les tests. Attendu : échec de compilation, `Badge` absent.
- [x] **Step 3:** écrire les messages et la machine à états. Le numéro de tour augmente à chaque ouverture du micro.
- [x] **Step 4:** lancer les tests avec `std,badge`, puis avec `std` seul. Attendu : réussite.
- [x] **Step 5:** commit `Add the badge conversation state`.

### Task 3: Consulter, changer de conversation, dormir

**Files:**
- Create: `model/src/badge/gesture.rs`
- Modify: `model/src/badge/state.rs`
- Test: modules `tests` des deux fichiers

**Interfaces:**
- Consumes: `Badge`, `Screen`, `ToPhone` de la tâche 2 ; `crate::touch::Event`.
- Produces:

```rust
pub enum Gesture { Tap(u16, u16), Hold(u16, u16), Left, Right, Up, Down }
impl Recognizer {
    pub fn touch(&mut self, now_ms: u64, event: &touch::Event) -> Option<Gesture>;
    pub fn tick(&mut self, now_ms: u64) -> Option<Gesture>; // Hold à 700 ms
}
// Badge
pub fn gesture(&mut self, now_ms: u64, gesture: &Gesture, scroll: ScrollEdge);
pub fn choose(&mut self, now_ms: u64, row: usize); // 0 : nouvelle conversation
pub fn ask_forget(&mut self, now_ms: u64);
pub fn answer_forget(&mut self, now_ms: u64, yes: bool);
pub fn set_usb(&mut self, now_ms: u64, usb: bool);
pub fn answer_ready(&self) -> bool;
pub struct ScrollEdge { pub top: bool, pub bottom: bool }
```

Valeurs : glissement à partir de 80 px, `HOLD_MS = 700`, `SLEEP_MS = 15_000`.

- [x] **Step 1:** écrire les tests :

| Test | Assertions |
| --- | --- |
| `swipes_open_and_close` | Horizontal : liste, puis retour. Haut : messages et effet `AskMessages`, puis bas : retour. Bas : réglages, puis haut : retour. |
| `a_swipe_scrolls_before_it_closes` | Avec `top: false`, un glissement vers le bas ne ferme pas les messages. |
| `touch_is_ignored_while_listening` | Aucun geste ne change l'écran `Listening`. |
| `the_answer_waits_behind_a_consulted_screen` | `Answer` reçu dans la liste : écran inchangé, `answer_ready()` vrai, retour sur `Answer`. |
| `choosing_a_conversation` | Ligne 0 → `NewConversation`. Ligne 2 → `Select` de la deuxième conversation. Retour à `Home`, réponse en attente oubliée. |
| `boot_leaves_a_consulted_screen` | Depuis la liste, au repos : `NewConversation`, écran `Home`. Avec une réponse en train d'être dite : `Mute`, écran inchangé. |
| `hold_replays_the_answer` | Sur `Answer`, `can_replay` vrai : effet `Replay`. Sinon aucun effet. |
| `forgetting_needs_a_confirmation` | BOOT sans effet pendant la confirmation. Oui → `ForgetPhone`, écran `Pairing`. |
| `sleeps_after_the_call` | 15 s après `CallClosed` ou le dernier geste → `Asleep`. Jamais en USB, en écoute, pendant `Working` ou un appel ouvert. |
| `wakes` | BOOT ou toucher → `Home` sans autre effet. PWR → `Listening`. Les messages sont effacés, les titres restent. |
| `offline_list` | `Link(false)` : la dernière liste reste lisible, la vue indique « Hors ligne ». |

- [x] **Step 2:** lancer les tests. Attendu : échec.
- [x] **Step 3:** écrire le code. **Step 4:** relancer. Attendu : réussite.
- [x] **Step 5:** commit `Add the badge gestures and sleep`.

### Task 4: Écrans

**Files:**
- Create: `ui/badge.slint`, `model/src/badge/app.rs`, `model/src/badge/text.rs`, `model/tests/badge.rs`
- Modify: `model/build.rs`, `model/src/lib.rs`

**Interfaces:**
- Consumes: `Badge`, `Recognizer`, `Stack`.
- Produces:

```rust
pub struct BadgeApp; // scène, état et reconnaissance des gestes
impl BadgeApp {
    pub fn new(now_ms: u64) -> Result<BadgeApp, PlatformError>;
    pub fn window(&self) -> &Window;
    pub fn touch(&mut self, now_ms: u64, event: touch::Event);
    pub fn button(&mut self, now_ms: u64, button: Button);
    pub fn phone(&mut self, now_ms: u64, message: FromPhone);
    pub fn level(&mut self, now_ms: u64, level: f32);
    pub fn power(&mut self, now_ms: u64, percent: u8, usb: bool);
    pub fn step(&mut self, now_ms: u64) -> Option<Effect>;
    pub fn asleep(&self) -> bool;
}
/// Garde ce que la police sait afficher, retire le Markdown simple, réunit les espaces.
pub fn printable(text: &str) -> String;
```

- [x] **Step 1:** dans `build.rs`, garder la compilation de `phase3.slint` telle quelle. Avec `CARGO_FEATURE_BADGE`, compiler aussi `badge.slint` par `slint_build::compile_with_output_path` vers `OUT_DIR/badge.rs`, inclus par `include!` dans un module séparé.
- [x] **Step 2:** écrire les tests de `printable` : `"**Oui**, l'œuf coûte 3 €"` → `"Oui, l'œuf coûte 3 €"` ; `"a → b 🙂"` → `"a - b"` ; espace insécable → espace ; `"- un\n- deux"` garde ses lignes. Un titre vide devient `"Sans titre"`.
- [x] **Step 3:** écrire dans `model/tests/badge.rs` le test `every_screen_draws_inside_the_circle`. Il amène `BadgeApp` sur chaque écran et chaque panne, avec un titre de 200 caractères et une réponse de 1 200, puis vérifie que les pixels hors du disque de rayon 233 restent de la couleur du fond. Écrire aussi `french_letters_have_glyphs` : chaque lettre de `àâäçéèêëîïôöùûüÿœæÀÂÇÉÈÊËÎÏÔÙÛŒ«»’€…°` dessine un glyphe différent du glyphe manquant.
- [x] **Step 4:** lancer. Attendu : échec.
- [x] **Step 5:** écrire `badge.slint` et `app.rs`. Figtree est importée par `import "stack-ui/Figtree-Variable.ttf"`, et Slint en extrait les graisses utilisées. Les caractères reçus à l'exécution doivent apparaître dans une chaîne du fichier pour être embarqués. Reprendre les textes, l'ordre et les positions de la maquette : une unité de la maquette vaut 1,6 px. Les gestes viennent de `Recognizer` ; Slint gère seulement le défilement et le toucher des lignes et des boutons.
- [x] **Step 6:** lancer les tests. Attendu : réussite. Ajouter un exemple `model/examples/badge_shots.rs` (feature `badge`) qui écrit une image PPM par écran dans un dossier donné en argument.
- [x] **Step 7:** produire les images et les comparer une à une à la maquette (`#screen=<id>`). Corriger les écarts de texte, d'alignement et de coupe.
- [x] **Step 8:** commit `Draw the badge screens`.

### Task 5: Téléphone fictif

**Files:**
- Create: `board-web/src/badge/mod.rs`, `board-web/src/badge/phone.rs`, `board-web/src/badge/runtime.rs`
- Modify: `board-web/Cargo.toml` (feature `badge`), `board-web/src/lib.rs`, `board-web/src/screen.rs` (`new_window`, `expand` et l'horloge en `pub(crate)`)

**Interfaces:**
- Consumes: `BadgeApp`, `ToPhone`, `FromPhone`, `Effect`.
- Produces, pour la page : `badge_start(now_ms)`, `badge_frame(now_ms) -> Option<Uint8ClampedArray>`, `badge_pointer(kind, x, y)`, `badge_press(boot)`, `badge_level(level)`, `badge_power(percent, usb)`, `badge_fault(code)`, `badge_output(ear, speaker)`, `badge_status() -> String` (nom de l'écran), `badge_take_beep() -> bool`, `badge_voice() -> String` (ce que fait le téléphone). `trait Phone { fn send(&mut self, now_ms: u64, message: ToPhone); fn poll(&mut self, now_ms: u64) -> Option<FromPhone>; }`, que le relais implémentera aussi.

Durées du téléphone fictif : phrase comprise après 1 s, réponse 2 s plus tard, voix pendant 15 s, appel fermé 20 s après la dernière activité.

- [x] **Step 1:** écrire les tests sur `Runtime` avec une horloge avancée à la main : question et réponse complètes ; chaque panne du tableau du design affiche son message ; `Discard` empêche toute réponse ; sans écouteurs et en mode discret, `Speaking` n'est jamais émis et `can_replay` est vrai ; une conversation neuve n'entre dans la liste qu'après `Understood` ; une réponse de plus de 1 200 caractères est coupée sur un mot, avec `cut: true`.
- [x] **Step 2:** lancer. Attendu : échec. **Step 3:** écrire le code. **Step 4:** relancer, y compris les tests existants de `board-web`. Attendu : réussite.
- [x] **Step 5:** commit `Simulate the phone of the badge`.

### Task 6: Page du simulateur

**Files:**
- Create: `board-web/www/badge.html`, `board-web/www/badge.js`, `board-web/www/badge.css`
- Modify: `scripts/web.sh` (copie `ui/stack-ui/` vers `board-web/www/stack-ui/`), `.gitignore`, `README.md`, `board-web/www/index.html` (un lien vers le badge)

**Interfaces:**
- Consumes: les fonctions `badge_*` de la tâche 5, `capture-worklet.js`.

- [x] **Step 1:** construire la page d'après la maquette, avec `tokens.css` et `bundle.css` chargés sans modification. Le disque de la maquette est remplacé par un `<canvas>` de 466 × 466. Garder les thèmes, PWR, BOOT, la barre d'espace, les pannes, les écouteurs, la batterie, l'USB et l'aide. Retirer la carte « Aller à un écran » et l'interrupteur « Veille automatique », car le vrai délai s'applique. Le choix « Relais du Mac » est désactivé, avec le texte « Le relais arrive à l'étape suivante. ».
- [x] **Step 2:** brancher le micro : un bouton « Activer le micro » alimente `badge_level`, calculé dans la page. Le son n'est ni gardé ni envoyé. Sans micro, un niveau fictif tient lieu de parole, et la page le dit.
- [x] **Step 3:** garder la même politique de sécurité que `index.html` (`connect-src 'self'`, aucun script en ligne).
- [x] **Step 4:** lancer `scripts/web.sh --build`. Attendu : code 0. Servir la page et dérouler dans le navigateur : question et réponse, trois usages de BOOT, changement de conversation, chaque panne, veille après l'appel, thème clair et sombre, largeur de 375 px. Attendu : console vide, aucun débordement.
- [x] **Step 5:** ouvrir `index.html`. Attendu : la démonstration fonctionne comme avant.
- [x] **Step 6:** commit `Add the badge simulator page`.

### Task 7: Contrôle final

- [x] **Step 1:** lancer les trois commandes de test, `cargo clippy` sur `model` et `board-web` avec `-D warnings`, et le skill `quality-gates` sur le code ajouté.
- [x] **Step 2:** compiler le firmware de `main` et celui de la branche avec la même commande. Attendu : les deux réussissent et leur taille est identique.
- [x] **Step 3:** lancer `scripts/check-private.sh`. Attendu : code 0.
- [x] **Step 4:** faire relire toute la branche, corriger, puis montrer la page à supergeoff. Le plan passe dans `docs/archive/` après sa validation.
