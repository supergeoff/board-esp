# Essai jetable du badge avec la carte : plan de réalisation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Savoir, par des mesures, si un téléphone Android verrouillé rejoint assez vite le badge qui se réveille, si le Bluetooth transporte la voix sans perte et si la batterie tient une journée.

**Architecture:** Un firmware d'essai se réveille seul à intervalle régulier, s'annonce, envoie une minute de blocs au débit de la voix, note ses temps et se rendort. Une petite application Android garde la liaison ouverte dans un service, compte les blocs reçus et range les relevés. supergeoff porte le badge et le téléphone une journée, sans rien faire de particulier.

**Tech Stack:** Rust 1.100 et esp-hal 1.3.0, trouble-host 0.8.0 (feature `security` en plus), Kotlin et Android SDK 35 (minSdk 31, targetSdk 35), JDK 17, coroutines 1.10.2, JUnit 4.

**Spec:** `docs/superpowers/specs/2026-12-22-badge-vocal-design.md`, « Étape 2 : essai jetable avec la carte ».

## Ce que supergeoff aura à faire

| Moment | Geste | Durée |
| --- | --- | --- |
| Essai sur la table | Accepter le flash, installer l'application, faire les trois réglages d'HyperOS, taper le code à six chiffres, puis dire une phrase entre deux appuis sur PWR et la réécouter. | 15 minutes |
| Un matin | Badge chargé et débranché : toucher « Commencer », puis appuyer sur PWR. | 1 minute |
| La journée et la nuit qui suit | Porter le badge et le téléphone comme d'habitude. La nuit, laisser si possible le téléphone hors charge. | Aucun geste |
| Le lendemain matin | Ouvrir l'application et toucher « Partager le relevé ». | 1 minute |
| Fin | Juger les résultats, puis accepter le flash qui remet la version 0.6.1. | 5 minutes |

## Global Constraints

- Chaque flash demande un accord distinct de supergeoff. Rien n'est poussé, publié ni fusionné.
- Le code de l'essai n'est pas conservé. Seuls `model/src/adpcm.rs` et ses tests peuvent être repris.
- La voix captée n'est jamais écrite dans un fichier, ni sur le badge ni sur le téléphone. **Pendant la campagne automatique, le micro tourne mais ce qu'il capte est jeté : les blocs envoyés ne contiennent que des zéros.** La source est fixée au réveil et PWR est ignoré jusqu'à la fin de la session. La vraie voix ne part qu'après un appui sur PWR.
- Les relevés contiennent des durées, des compteurs et le pourcentage de batterie, sans aucun texte, son ni adresse Bluetooth.
- La table de partitions ne change pas et `nvs` n'est jamais écrite : le Wi-Fi enregistré et le volume survivent à l'essai. Le lien d'association et les relevés vivent en mémoire RTC.
- Aucun son pendant la campagne. Le téléphone ne joue la voix qu'au toucher de « Écouter ».
- `trouble_host` est journalisé au niveau `warn` seulement, car il écrit sinon les clés du téléphone. Le journal d'association n'est pas conservé.
- Aucune donnée personnelle, adresse de serveur ni chemin absolu dans les fichiers suivis par Git.
- Le firmware se construit sur le Mac. L'application se construit sur la machine de développement, qui a déjà le SDK 35 et sa licence acceptée. Aucun SDK n'est installé sur le Mac.
- Code et commentaires en anglais ; textes de l'application en français.

## Téléphone de l'essai

Poco F8 Ultra, vendu avec Android 16 et HyperOS 3. La version réelle est relevée par l'application et inscrite dans le CSV. HyperOS arrête volontiers les applications en arrière-plan, même avec un service de premier plan. Trois réglages réduisent ce risque et sont faits avant toute mesure :

1. **Démarrage automatique** en arrière-plan autorisé pour l'application, sans quoi elle peut ne pas repartir après un redémarrage.
2. **Économiseur de batterie** de l'application sur « Aucune restriction ».
3. Application **verrouillée** dans la liste des applications récentes.

L'installation par `adb` exige sur Xiaomi l'option « Installer via USB », qui demande un compte Xiaomi et une carte SIM. L'APK est donc ouvert sur le téléphone, et `adb` reste facultatif.

## Review Focus

- Le téléphone est absent ou son Bluetooth est coupé : le badge abandonne après 30 secondes, note l'échec et se rendort. Il ne vide pas sa batterie à s'annoncer.
- Le téléphone redémarre ou Android arrête l'application pendant la journée : le relevé montre le trou, avec l'heure du dernier réveil réussi, au lieu de le cacher. L'application note aussi chaque démarrage de son processus et la raison du dernier arrêt (`getHistoricalProcessExitReasons`), pour distinguer HyperOS d'une panne du Bluetooth.
- Le lien d'association est perdu d'un seul côté : l'application affiche « À associer de nouveau » et le badge note la cause, sans boucle rapide de connexions.
- La batterie se vide complètement : les relevés déjà transmis restent sur le téléphone. Seuls ceux de la mémoire RTC sont perdus.
- PWR ou l'écran est touché dans une poche : la session s'arrête seule et le réveil est compté à part. Une broche qui reste active 5 secondes est désarmée pour cette veille, et `flags` le note : le badge ne redémarre jamais en boucle.

## Échanges entre le badge et le téléphone

Entiers en petit-boutiste. Service `9a37db1e-2758-4133-a668-4dda4dab2539`. Toutes les caractéristiques exigent un lien chiffré et authentifié.

| Caractéristique | UUID | Contenu |
| --- | --- | --- |
| Voix, notification | `aaaa5cbe-42f7-4478-a04a-3874620c42cb` | `seq: u16, predictor: i16, index: u8, kind: u8`, puis 160 octets d'ADPCM (20 ms à 16 kHz). `kind` : 0 bloc de zéros, 1 micro, 2 fin de session sans données. |
| Relevé, notification | `21d8c25c-417b-4b69-8471-cd3821f0a726` | Un `WakeRecord` de 28 octets. |
| Commande, écriture avec réponse | `9fdec1dc-9ead-4f28-8e91-ad8997cd964b` | `1, period_min: u16, session_s: u16, screen: u8, count: u16` lance une campagne de `count` sessions. Ensuite, la période devient six fois plus longue pendant 5 réveils, puis la campagne s'arrête. `3` l'arrête aussitôt. |

Une notification de voix fait 166 octets : 50 par seconde, soit 8,3 Ko/s, sous la limite de 244 octets d'un MTU de 247.

`WakeRecord`, dans l'ordre : `n: u16`, `cause: u8` (0 minuterie, 1 PWR, 2 démarrage, 3 toucher), `outcome: u8` (0 complet, 1 téléphone absent, 2 lien perdu, 3 chiffrement refusé, 255 en cours), `at_s: u32` (horloge RTC), `adv_ms`, `connected_ms`, `encrypted_ms`, `subscribed_ms`, `first_sent_ms: u16` (depuis le début du programme, au plus 65534, et 65535 si non atteint), `sent: u16`, `dropped: u16`, `interval_us_div_1250: u8`, `phy: u8`, `battery: u8` (255 si inconnue), `flags: u8` (bit 0 USB présent, bit 1 écran allumé, bit 2 PWR désarmé, bit 3 toucher désarmé), `boot_ms: u16`.

`boot_ms` est le temps passé avant le début du programme. Il se calcule aux réveils par minuterie, avec le compteur RTC brut lu au début de `main`, moins la cible brute de la minuterie, multiplié par la période du compteur. Il vaut 65535 aux autres réveils. Tous les autres temps partent du premier `Instant::now()` de `main`, soustrait partout.

**Déroulement d'une session.** Dès l'abonnement, le badge envoie son relevé en cours (`outcome` 255), et l'application y rattache la session par `n`. Le `seq` part alors de 0 et `session_s` commence. À la fin, le badge vide sa réserve pendant 10 secondes au plus, envoie `kind` 2 et tous les relevés de sa mémoire, dont la version finale du relevé en cours, attend 1 seconde, se déconnecte et dort. L'application fusionne les relevés par `n`.

## File Structure

| Fichier | Rôle |
| --- | --- |
| `model/src/adpcm.rs` | Codeur et décodeur IMA ADPCM par blocs de 320 échantillons. |
| `model/src/essai.rs` (feature `essai`) | `WakeRecord`, `Command` et `Ring` des relevés. |
| `src/bin/essai.rs` | Démarrage, ordre des tâches, décision de dormir. |
| `src/bin/essai/{link,voice,sleep}.rs` | Bluetooth et association ; micro et blocs ; veille et mémoire RTC. |
| Application RELAIS, dépôt GitHub `supergeoff/relais-app` | `Protocol.kt`, `Adpcm.kt`, `Records.kt` (calculs, sans Android), `LinkService.kt`, `LinkState.kt`, `Ui.kt`, `MainActivity.kt`. |

Le firmware part d'un worktree `~/dev/board-esp-essai`, branche `essai-carte` depuis `main`. Les agents lisent le design et ce plan par leur chemin dans la branche `badge-simulateur`, où ce plan est commité.

---

### Task 1: Blocs de voix et relevés

**Files:** Create `model/src/adpcm.rs`, `model/src/essai.rs` ; Modify `model/src/lib.rs`, `model/Cargo.toml` ; Test dans les mêmes fichiers.

**Interfaces, Produces:**
- `pub struct Adpcm { pub predictor: i16, pub index: u8 }`, `encode(&mut self, pcm: &[i16; 320]) -> [u8; 160]`, `decode(&mut self, data: &[u8; 160]) -> [i16; 320]`
- `WakeRecord` avec `to_bytes() -> [u8; 28]` et `from_bytes` ; `Command::parse(&[u8]) -> Option<Command>`
- `Ring` : 200 relevés, `push`, `replace_last`, `iter()`, valide seulement si son en-tête magique et sa somme de contrôle sont justes (mémoire RTC au premier démarrage)
- `State` : relevés, lien d'association en octets (avec la clé d'identité du téléphone), réglages de la campagne et prochain `n`, 7 Ko au plus, pour la mémoire RTC rapide

- [ ] **Step 1:** écrire les tests : aller-retour d'un sinus avec un rapport signal sur bruit d'au moins 20 dB ; un bloc décodé seul, à partir de son propre `predictor` et `index`, égale le même bloc décodé à la suite ; `WakeRecord` fait exactement 28 octets et survit à l'aller-retour ; commandes tronquées ou inconnues refusées ; `Ring` rend les 200 derniers relevés dans l'ordre et se vide si la mémoire est quelconque.
- [ ] **Step 2:** les voir échouer, écrire le code, les voir réussir (tests du modèle avec `--features std,essai`).
- [ ] **Step 3:** écrire `model/tests/data/essai-vectors.txt` : trois blocs d'un sinus, leur ADPCM et un `WakeRecord`, en hexadécimal. L'application s'en sert à la tâche 4.
- [ ] **Step 4:** commit « Add the voice blocks and wake records of the board trial ».

### Task 2: Réveil, liaison et veille

**Files:** Create `src/bin/essai.rs`, `src/bin/essai/link.rs`, `src/bin/essai/sleep.rs` ; Modify `Cargo.toml` (binaire `essai`, `required-features = ["essai"]`, `trouble-host/security` activée par cette seule feature).

**Interfaces, Consumes:** Task 1, `board_esp::axp2101`. **Produces:** `link::BLOCKS` (anneau statique de 500 blocs, avec mutex et signal, qui jette le plus ancien quand il est plein), `link::SUBSCRIBED: Signal`, `sleep::enter(next_wake: Option<Duration>) -> !`.

- [ ] **Step 1:** le contrôleur et l'hôte Bluetooth vivent dans un fil de priorité 2, l'audio dans un fil de priorité 1. L'I2C bloquant, les codecs et l'écran restent dans `main`, de priorité 0, et ne retardent donc pas l'annonce. Ni PSRAM, ni Slint, ni Wi-Fi. GPIO 1 et 2 passent à l'état haut à chaque démarrage.
- [ ] **Step 2:** annonce non dirigée toutes les 20 à 30 ms, avec le nom `badge-essai` et l'adresse fixe actuelle. À la connexion, demander l'intervalle de 15 ms, la longueur de 251 octets et le PHY 2M, puis noter les valeurs obtenues.
- [ ] **Step 3:** association : `DisplayOnly`, `set_bondable(true)` avant l'appairage. Le code s'écrit sur le port série. Le lien est rangé en mémoire RTC et rechargé par `add_bond_information` avant l'annonce. Sans lien enregistré, le badge reste éveillé tant que l'USB est présent. Un chiffrement refusé donne `outcome` 3 et une veille immédiate.
- [ ] **Step 4:** fin d'un réveil : 30 secondes sans connexion, session terminée, ou lien perdu depuis 5 secondes. Le relevé est dans `Ring` avant toute veille. Un réveil au toucher ouvre la liaison et allume l'écran 15 secondes, sans voix.
- [ ] **Step 5:** veille : reprendre de `src/bin/main/power.rs` l'arrêt de l'IMU, d'ALDO1, de l'écran et de l'amplificateur, puis les verrous des sorties. Armer PWR, le tactile et, pendant une campagne, la minuterie. BOOT n'est pas armé. Le toucher reste actif pour compter les réveils causés par une poche, comme sur le vrai badge.
- [ ] **Step 6:** compiler en release, clippy sans alerte nouvelle, et vérifier que le firmware normal compile toujours. Noter la mémoire interne libre calculée. Commit « Wake, link and sleep in the board trial ».

### Task 3: Voix et écran

**Files:** Create `src/bin/essai/voice.rs` ; Modify `src/bin/essai.rs`.

**Interfaces, Consumes:** `link::BLOCKS`, `Adpcm`.

- [ ] **Step 1:** reprendre de `audio.rs` l'initialisation des codecs et l'anneau de réception de 16 Kio, sans la limite de cinq secondes. Garder un micro sur deux.
- [ ] **Step 2:** session automatique : le micro tourne, ses échantillons sont jetés, et un bloc de zéros part au même rythme pendant `session_s`. Session par PWR : la voix du micro part jusqu'au second appui, ou 60 secondes au plus.
- [ ] **Step 3:** en session par PWR, la voix entre dans la réserve de 10 secondes dès le réveil, pour parler avant d'être relié. Chaque bloc jeté augmente `dropped`. Une notification refusée faute de mémoire est réessayée après 5 ms et n'est jamais comptée comme envoyée.
- [ ] **Step 4:** écran d'une session automatique si `screen` vaut 1 : fond noir et bandes blanches sur 10 % de la surface, luminosité de la version 0.6.1, éteint à la fin. Sans lui, la mesure d'autonomie serait trop optimiste.
- [ ] **Step 5:** compiler, clippy, commit « Stream the voice in the board trial ».

### Task 4: Application Android

**Files:** dépôt `relais-app` (`~/projects/relais-app` sur la machine de développement), paquet `top.supergeoff.badgeessai`. Reprendre la structure Gradle de dictee-app, sans Compose ni dépendance Google.

**Interfaces, Consumes:** le tableau des échanges et `essai-vectors.txt`.

- [ ] **Step 1:** tests JVM d'abord : les vecteurs de la tâche 1 donnent les mêmes octets en Kotlin ; les blocs manquants et en double sont comptés par `seq` ; relevés fusionnés par `n` sans doublon, la version finale remplaçant celle en cours ; réveils prévus mais jamais reçus comptés comme manquants.
- [ ] **Step 2:** `LinkService`, de type `connectedDevice`, démarré depuis l'écran et après `BOOT_COMPLETED`. Il garde un seul `BluetoothGatt`, ouvert avec `autoConnect = true` sur le badge associé. Après une erreur ou une coupure du Bluetooth, il le ferme et le recrée 5 secondes plus tard. À chaque connexion : MTU, priorité haute, services, abonnements, commande en attente. Un wake lock partiel est tenu pendant la session, 90 secondes au plus. Si le chiffrement est refusé, il s'arrête et l'écran affiche « À associer de nouveau ».
  Permissions : `BLUETOOTH_SCAN` (`neverForLocation`), `BLUETOOTH_CONNECT`, `POST_NOTIFICATIONS`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_CONNECTED_DEVICE`, `RECEIVE_BOOT_COMPLETED`, `WAKE_LOCK`, `INTERNET`, `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`. L'application demande l'exemption d'optimisation de batterie, comme le fera la vraie. `allowBackup` vaut `false`.
- [ ] **Step 3:** pendant chaque session, le service demande `https://connectivitycheck.gstatic.com/generate_204` et note la durée ou l'échec. Cela montre si le réseau répond téléphone verrouillé.
- [ ] **Step 4:** chaque session s'ajoute à un fichier CSV interne : relevé du badge, blocs reçus et manquants, temps entre connexion et premier bloc reçu, durée réelle, délai réseau, téléphone verrouillé, en Doze, en charge, casque Bluetooth relié, exemption accordée.
- [ ] **Step 5:** un seul écran : « Associer », état de la liaison et dernier réveil, un bouton vers la fiche système de l'application avec le rappel des trois réglages d'HyperOS, « Essai : 10 réveils » (1 minute, 10 secondes, sans écran), « Commencer » (20 minutes, 60 secondes, avec écran, 48 sessions), « Arrêter », « Écouter » la dernière prise de voix gardée en mémoire, « Partager le relevé » (CSV en texte par `ACTION_SEND`). Une commande touchée pendant que le badge dort est gardée, et l'écran dit « Appuie sur PWR pour l'appliquer ».
- [ ] **Step 6:** `./gradlew testDebugUnitTest lintDebug assembleDebug` passe. Commit local « Add the board trial app ».

### Task 5: Relecture et essai sur la table

Réservée à l'agent principal, avec supergeoff.

- [ ] **Step 1:** un relecteur contrôle les deux programmes avant tout flash : échanges identiques des deux côtés, sortie de chaque attente, rien d'écrit dans `nvs`, aucune voix captée envoyée en session automatique.
- [ ] **Step 2:** **demander l'accord pour le flash 1.** Construire et garder d'abord l'image 0.6.1, car `ota_0` sera écrasée. Réveiller la carte avant chaque flash, puis flasher le binaire `essai` par USB dans `ota_0`.
- [ ] **Step 3:** supergeoff ouvre l'APK sur son téléphone et fait les trois réglages d'HyperOS. Il associe le badge avec le code lu sur le port série.
- [ ] **Step 4:** supergeoff dit une phrase entre deux appuis sur PWR et la réécoute. Il juge si la voix est claire.
- [ ] **Step 5:** « Essai : 10 réveils », téléphone verrouillé. Si `adb` est disponible, une seconde série avec Doze forcé, puis retour à l'état normal du téléphone.
- [ ] **Step 6:** continuer si aucune session n'a perdu plus de 1 % de ses blocs et si au moins neuf réveils sur dix aboutissent. Sinon, chercher la cause avant la campagne. Chaque nouveau flash redemande un accord.

### Task 6: Une journée et une nuit (abandonnée)

supergeoff a refusé cet essai le 24 décembre 2026 : l'application et le firmware ne sont pas finis. L'autonomie se mesurera pendant l'usage normal du produit terminé.

- [ ] **Step 1:** batterie chargée, USB débranché, « Commencer » puis PWR. Le badge fait 48 sessions en 16 heures, puis 5 réveils espacés de deux heures pendant la nuit.
- [ ] **Step 2:** le lendemain, « Partager le relevé ». L'agent calcule, avec un script :
  - les réveils aboutis et le délai entre le réveil et le premier bloc (médiane, 95e centile, pire), en séparant téléphone en Doze, en charge ou utilisé ;
  - les blocs perdus, puis le délai et les échecs du réseau ;
  - le pourcentage perdu par heure de journée et pendant la nuit. Une baisse de 0 ou 1 % se note « non mesurable », car la jauge est au pourcent près ;
  - les réveils par PWR ou au toucher que supergeoff n'a pas voulus.

### Task 7: Repli si le téléphone rejoint mal le badge

Seulement si supergeoff juge les délais de la tâche 6 trop longs, ou si Android a arrêté le service.

- [ ] **Step 1:** associer aussi le badge par `CompanionDeviceManager` et observer sa présence, puis refaire une demi-journée avec le même firmware. Aucun flash n'est nécessaire.
- [ ] **Step 2:** si cela ne suffit pas, le design prévoit la veille légère avec une liaison ouverte. Elle fait l'objet d'un plan à part, car elle change la veille du badge.

### Task 8: Résultats et remise en état

- [ ] **Step 1:** écrire les mesures dans Findings et un commentaire sur Kaneo PER-44. Présenter à supergeoff un tableau par preuve : résultat, limite, conséquence pour l'application et le firmware.
- [ ] **Step 2:** **demander l'accord pour le flash final**, puis remettre la version 0.6.1 et vérifier que le Wi-Fi enregistré et le volume sont intacts. supergeoff désinstalle l'application.
- [ ] **Step 3:** reporter les décisions dans le design. Garder `adpcm.rs` si le format est retenu. Supprimer la branche et l'application d'essai seulement avec l'accord de supergeoff.

## Limites acceptées

- L'autonomie est mesurée avec le pourcentage de la carte, pour 48 minutes d'activité simulée par jour. C'est une borne haute : la PSRAM et l'interface complète n'y sont pas.
- L'essai ne mène pas de vrai appel Realtime depuis le téléphone et ne joue pas la réponse dans des écouteurs. La demande réseau remplace l'appel ; le reste appartient à l'étape 3.
- Une seule journée et un seul téléphone sont essayés.
