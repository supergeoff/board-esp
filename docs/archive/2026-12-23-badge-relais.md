# Relais du badge vers Open WebUI, plan de réalisation

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** remplacer le téléphone fictif du simulateur par un relais en Kotlin sur le Mac, qui mène de vrais appels Realtime avec Open WebUI.

**Architecture:** un module Kotlin sans Android (`relay`) tient la session du compte, l'appel et la conversation. Un programme pour le Mac (`mac`) lui ajoute une liaison WebSocket locale et la sortie du son. La page du simulateur envoie au relais les messages du badge et la voix du micro. L'application Android reprendra `relay` sans le modifier.

**Tech Stack:** Kotlin 2.2.21 et JDK 17 (comme dictee), Gradle avec wrapper, kotlinx-coroutines 1.10.2, kotlinx-serialization-json, OkHttp 5 (HTTP et WebSocket client, compatible Android), Java-WebSocket 1.6.1 (serveur local, module `mac` seul), JUnit et MockWebServer. Côté page : Rust 1.100.1, serde_json, JavaScript sans bibliothèque.

**Spec:** `docs/superpowers/specs/2026-12-22-badge-vocal-design.md`, étape 1, « Vraies réponses ».

**Hors de ce plan :** Android, le Bluetooth, l'ADPCM, le firmware et la création du dépôt GitHub.

## Global Constraints

- Deux dossiers : le relais dans un nouveau dépôt Git local, `~/dev/badge-relais` (nom provisoire, supergeoff choisit le nom avant toute publication, licence GPLv3) ; la page dans `~/dev/board-esp-badge`, branche `badge-simulateur`. Rien n'est poussé.
- `relay` n'importe ni `java.awt`, ni `javax.sound`, ni `java.net.http`, ni `com.sun`, ni Java-WebSocket : ces classes manquent sur Android ou n'y servent pas. Un test parcourt les sources et échoue sinon.
- L'horloge, le hasard, le son et les fichiers sont fournis à `relay` par des interfaces. Aucun test n'attend en temps réel.
- La session et l'adresse d'Open WebUI vivent dans `~/Library/Application Support/badge-relais/`, dossier en 0700 et fichiers en 0600. Elles n'apparaissent ni dans un dépôt, ni dans un journal, ni dans un rapport d'agent.
- Les journaux contiennent des types d'événements, des durées et des tailles, jamais un texte de conversation ni un jeton. Une exception est notée par sa classe seule, car son message contient souvent le nom du serveur. L'audio n'est jamais écrit sur disque.
- Les dépôts seront publics : aucune donnée personnelle, adresse de serveur ni chemin absolu.
- Aucun agent n'écrit dans le vrai compte. Seul l'agent principal lance les essais réels (tâches 3 et 10), dans des conversations créées pour cela.
- Tout Chrome de test est lancé avec `--mute-audio`. Le port 8765 sert la page à supergeoff et ne doit pas être arrêté par un agent.
- Chaque commit finit par une ligne `Co-Authored-By` au nom du modèle qui l'écrit.

## Faits vérifiés dans Open WebUI 0.14.2

Ces faits viennent de la lecture du code, commit `e18db2e`. Un agent les relit dans le clone avant de coder sa tâche.

| Sujet | Fait | Source |
| --- | --- | --- |
| Demande de connexion | `POST /api/v1/auths/sessions/requests` avec `name`, `redirect_uri`, `state` (32 à 256 caractères), `code_challenge` (43). Rend `session_id`, valable 10 minutes. | `routers/sessions.py` |
| Approbation | La page est `/auth/sessions/{session_id}`. Le retour se fait sur `http://127.0.0.1:<port>` avec `code` et `state`. Le code vit 60 secondes. | idem |
| Échange | `POST …/exchange` avec `session_id`, `code`, `code_verifier`, `redirect_uri`. Refusé si la requête porte `Origin`, `Referer`, `Sec-Fetch-*` ou un cookie. | idem |
| Renouvellement | `POST …/refresh` avec `refresh_token` et `request_id`. Le jeton de renouvellement change à chaque fois. **Rejouer un ancien jeton sans le même `request_id` révoque la session.** Mêmes en-têtes interdits que pour l'échange. | `utils/sessions.py` |
| Appel | `/api/v1/audio/realtime`. Premier message : `auth`, avec `token`, `model_id`, et `chat_id` ou `machine_id` s'ils existent. Réponse : `bridge.ready`, PCM 16 bits à 24 kHz. | `routers/audio/realtime.py` |
| Durée | Le serveur vérifie l'accès toutes les 60 secondes et ferme l'appel quand le jeton du début a expiré (15 minutes par défaut). | idem |
| Commandes | Seules `bridge.ping` et celles de `CallProtocol.command` passent, avec exactement leurs champs. Toute autre ferme l'appel, sauf une troncature invalide, qui rend une erreur `fatal: false`. Un bloc audio fait 48 000 octets au plus. | idem |
| Une réponse à la fois | Une erreur du fournisseur ferme l'appel, sauf l'annulation d'une réponse déjà finie. Demander une réponse pendant qu'une autre est active est une telle erreur. La page attend donc `response.done` et la fin du son. | idem, `realtime.ts` (`flush`) |
| Mémoire de la voix | La voix ne connaît la conversation que par `bridge.context`. La page l'envoie à l'ouverture, puis avant chaque demande si l'extrait a changé. | `realtime.ts` (`syncContext`) |
| Réponse vocale | Par défaut, le serveur ne répond jamais seul ; un réglage d'administration peut changer cela. `bridge.respond` avec `item_id` n'est accepté qu'une fois par morceau transcrit, et cette réponse entend tous les morceaux précédents. | idem |
| Morceaux vides | Le serveur retire lui-même un morceau sans texte. | idem |
| Demande au modèle | `POST /api/chat/completions`, avec un `session_id` non vide pour que la réponse tourne en arrière-plan. Aucun Socket.IO n'est nécessaire. `user_message` contient aussi `models`. | `main.py`, `Chat.svelte` (`sendMessageSocket`) |
| Suivi | `GET /api/v1/chats/{id}` rend les messages, le texte en cours et `run_ids`. Une conversation introuvable rend 401, sans rapport avec la session. | `routers/chats.py` |
| Approbation en attente | Le message garde `done: false` et son travail disparaît de `run_ids`. La reprise crée un nouveau travail. | `utils/middleware.py` |
| Arrêt | `POST /api/v1/chats/{id}/runs/cancel`. Un travail arrêté devient `done: true`, avec ses appels d'outil `incomplete`. Aucun champ ne dit « annulé ». | `main.py`, `utils/middleware.py` |
| Écriture | Ajouter un message : `POST /api/v1/chats/{id}` avec `history.currentId` et les seuls messages changés. Voix d'un message : `POST /api/v1/chats/{id}/messages/{mid}` avec `voice`, qui remplace l'ancienne valeur : envoyer la fusion. | `Chat.svelte` (`addVoiceMessage`, `saveVoice`) |

## Règles de comportement

Le téléphone fictif (`board-web/src/badge/phone.rs`) et ses tests décrivent ce que le badge attend. Le relais suit les mêmes règles, plus celles-ci :

1. **Une prise, une demande.** Les morceaux transcrits entre `start` et `send` sont réunis par des espaces, dans leur ordre d'arrivée au micro. Un seul `bridge.respond` part, avec le dernier morceau non vide. Un seul message est écrit dans la conversation, et c'est ce texte réuni qui est soumis au modèle.
2. **Fin de prise.** Les délais courent à partir de l'envoi du dernier bloc de voix sur un appel prêt, jamais depuis `send`.
   - Le relais envoie d'un bloc 2 secondes de silence, puis continue au rythme réel tant qu'un morceau est ouvert, 3 secondes au plus. Il attend au moins 800 ms. Il conclut quand 700 ms passent sans nouveau début de parole et que tous les morceaux sont transcrits.
   - Sans aucune parole détectée au bout de 1,5 seconde, ou si tout est vide, il répond `failed` avec `not_understood`.
   - Une transcription peut prendre 15 secondes. Au-delà, il répond `failed` avec `voice_unavailable` et ferme l'appel, sans soumettre un texte partiel.
   - Un morceau appartient à la prise ouverte au moment de son `speech_started`.
   - Il n'envoie jamais `input_audio_buffer.commit`, car un tampon vide peut fermer l'appel.

   Durées mesurées pendant l'essai réel de bout en bout : quand la voix répond seule, elle commence 2,5 à 5,6 secondes après `send`.
   - La voix d'une nouvelle prise attend que la précédente ait son résultat, 30 secondes au plus.
3. **Rien avant `send`.** Aucun texte n'est écrit et aucune réponse n'est demandée tant que le micro du badge est ouvert.
4. **Phrase jetée.** `discard` ferme l'appel sans rien écrire. L'appel suivant est neuf.
5. **Chaque `send` a une fin :** `answer`, `failed` ou `approval`. L'approbation est examinée en premier, annoncée par la voix comme dans la page, et le suivi continue ensuite. Hors approbation, un travail absent de `run_ids` et non terminé deux lectures de suite est un échec.
6. **`call_closed`** porte le numéro du dernier `start` reçu. Il suit aussi `discard`, `select` et `new_conversation`, mais pas une réouverture décidée par le relais.
7. **Voix coupée par la liaison.** Au retour du badge, le relais envoie `speaking(turn, false)` si une voix s'est arrêtée entre-temps.
8. **Dix minutes.** Une conversation est quittée dix minutes après son dernier échange ou son choix, hors appel. Le compteur repart dès qu'une question est comprise, même si la réponse échoue.
9. **Session du badge.** Le badge ouvre la liaison avec un identifiant tiré à son démarrage. Le même identifiant sous 10 secondes reprend l'appel. Un autre identifiant est un badge redémarré : l'appel précédent est fermé et ses réponses ne sont plus transmises, car les numéros de tour repartent à 1.
10. **Renouvellement.** L'accès est renouvelé avant un appel s'il expire dans moins de 5 minutes. Un appel ouvert est fermé puis rouvert pendant une pause quand il lui reste moins de 3 minutes. Si l'appel tombe pendant un travail du modèle, le suivi continue et la réponse est affichée sans être dite.
11. **Une réponse à la fois.** Les demandes de réponse passent par une file. La suivante part quand la précédente a reçu `response.done` et que son son est fini, coupé ou ignoré. Une annulation demandée avant `response.created` attend cet événement.
12. **Couper et interrompre.** Le badge envoie `mute` pour BOOT, et `mute` puis `start` pour PWR.
    - `mute` arrête le son et retient la position entendue. La réponse n'est ni annulée ni tronquée, car son texte s'affiche.
    - `start` annule la réponse encore active et ignore son son. Si un `mute` du tour précédent vient d'arriver, il envoie `conversation.item.truncate` avec la position retenue.
    - Une annonce d'état (`bridge.status`) n'est jamais tronquée.
13. **Mode discret.** La voix n'est pas jouée, compte comme finie, et reste en mémoire pour `replay`.
14. **Mémoire de la voix.** `bridge.context` part après `bridge.ready`, puis avant chaque demande de réponse si l'extrait a changé.
15. **Nouvelle demande pendant un travail.** Si la voix délègue la nouvelle phrase, le relais arrête l'ancien travail, attend `done: true` et son absence de `run_ids`, 15 secondes au plus, puis soumet la nouvelle. Il retient lui-même les arrêts qu'il a demandés. Si la voix répond seule, l'ancien travail se termine et s'écrit, sans être dit.
16. **Travail d'une autre page.** Si la conversation répond déjà à une demande venue d'ailleurs, le relais ne l'arrête pas et répond `failed` avec `model_failed`. La page d'Open WebUI refuse aussi la demande dans ce cas.
17. **Inactivité.** L'appel se ferme après 20 secondes sans activité. Le compte est suspendu pendant l'écoute, le travail et la voix, mais pas pendant une approbation.
18. **Oublier le téléphone.** Le relais rejoue la suite du téléphone fictif, jusqu'à `pairing_code` sans code. La session du compte n'est pas effacée.

## Messages entre la page et le relais

Texte JSON sur `ws://127.0.0.1:8766/badge`. Les noms suivent `model/src/badge/messages.rs`, en minuscules avec des tirets bas.

```json
{"type":"hello","version":1,"session":"3f0c…"}
{"type":"start","turn":3}
{"type":"select","id":"…"}
{"type":"output","ear":true,"speaker":false}
{"type":"answer","turn":3,"text":"…","cut":false}
{"type":"failed","turn":3,"failure":"no_network"}
{"type":"conversations","items":[{"id":"…","title":"…","when":"Hier"}]}
```

- Le relais répond à `hello` par son propre `hello`, puis `link`, `phone`, `current`, `conversations` et `messages`. Une version différente ferme la liaison avec le code 4001. Une page remplacée par une autre reçoit le code 4002. La page ne réessaie d'elle-même après aucun des deux.
- `output` remplace, pour le simulateur, la détection des écouteurs du téléphone.
- La voix passe en binaire : le numéro de tour sur 4 octets (petit-boutiste), puis du PCM 16 bits mono à 16 kHz. Une voix d'un autre tour que le tour ouvert est ignorée.
- `link` avec `false` est produit par la page elle-même quand la liaison tombe.

## Review Focus

1. Le relais s'arrête entre l'envoi d'un renouvellement et sa réponse : la session survit au redémarrage. Tâche 2.
2. Une pause au milieu d'une question, puis une transcription qui arrive dans le désordre : une seule demande, dans le bon ordre. Tâche 3.
3. `discard` arrive pendant la transcription ou pendant l'ouverture de l'appel : rien n'est écrit. Tâches 3 et 6.
4. Une nouvelle demande arrive pendant le travail du modèle : l'ancienne est arrêtée, puis la nouvelle part. Tâches 4 et 5.
5. Une page web quelconque tente de joindre le relais : elle est refusée. Tâche 7.

## Fichiers

| Fichier | Rôle |
| --- | --- |
| `relay/…/link/Messages.kt` | Messages du badge et leur JSON. |
| `relay/…/account/Session.kt`, `SignIn.kt` | Connexion, renouvellement, stockage par interface. |
| `relay/…/webui/WebUi.kt` | Requêtes HTTP : configuration, modèles, conversations, demandes. |
| `relay/…/webui/History.kt` | Branche courante, texte visible, état d'une réponse, extrait pour la voix. |
| `relay/…/call/Bridge.kt` | Liaison WebSocket et commandes autorisées. |
| `relay/…/call/Call.kt` | Prises, réponses, demandes déléguées, interruption. |
| `relay/…/call/Pcm.kt` | Conversion de 16 à 24 kHz. |
| `relay/…/call/Delegation.kt` | Lien entre l'appel et la conversation. |
| `relay/…/Phone.kt`, `Texts.kt` | Ce que le badge voit : tours, conversation courante, délais, pannes. |
| `mac/…/Main.kt`, `Server.kt`, `Speaker.kt`, `Files.kt` | Commandes, liaison locale, son, fichiers. |
| `board-web/src/badge/relay.rs` | Téléphone relié au relais. |
| `board-web/www/badge-relay.js` | Liaison et envoi de la voix. |

---

### Task 1: Projet Kotlin et messages

**Files:** Create: `settings.gradle.kts`, `build.gradle.kts`, `mise.toml`, `LICENSE`, `README.md`, `.gitignore`, `relay/build.gradle.kts`, `mac/build.gradle.kts`, `relay/…/link/Messages.kt` et ses tests.

**Interfaces, Produces:** `sealed interface ToPhone` et `sealed interface FromPhone`, mêmes variantes que `messages.rs`, plus `Hello` et `Output` ; `fun decode(text: String): ToPhone?` (null si invalide) ; `fun encode(message: FromPhone): String`.

- [x] **Step 1:** `git init`, installer le JDK 17 par `mise.toml` du projet et créer le wrapper Gradle. Rien n'est installé hors de mise et du projet. Choisir la dernière version stable d'OkHttp 5 et de kotlinx-serialization qui compile avec Kotlin 2.2.21.
- [x] **Step 2:** écrire les tests des messages : chaque variante, champ manquant, type inconnu, numéro négatif, texte de plus de 64 Ko refusé.
- [x] **Step 3:** les voir échouer, écrire `Messages.kt`, les voir passer.
- [x] **Step 4:** écrire le test des imports interdits dans `relay`, et le voir échouer sur un import ajouté puis retiré.
- [x] **Step 5:** `./gradlew check`. Commit `Start the relay with the badge messages`.

### Task 2: Session du compte

**Files:** Create: `account/Session.kt`, `account/SignIn.kt`, `mac/…/Files.kt`, `mac/…/Main.kt` (commandes `connexion`, `deconnexion`, `etat`).

**Interfaces, Produces:** `class Session(store: SessionStore, http, clock)` avec `suspend fun token(minValid: Duration): String` et `class SessionExpired : Exception` ; `interface SessionStore { fun load(): Stored?; fun save(value: Stored); fun clear() }` ; `class SignIn` qui rend l'adresse à ouvrir, puis attend le retour local.

- [x] **Step 1:** écrire les tests contre MockWebServer : PKCE correct, `state` différent refusé, retour attendu 10 minutes au plus, aucun en-tête de navigateur envoyé.
- [x] **Step 2:** écrire les tests du renouvellement : `request_id` enregistré avant l'envoi ; après un arrêt, le même couple jeton et `request_id` repart ; deux demandes simultanées ne font qu'un renouvellement ; un 401 efface la session et lève `SessionExpired` ; une panne réseau la garde.
- [x] **Step 3:** écrire le code, voir passer les tests.
- [x] **Step 4:** écrire `Files.kt` : écriture dans un fichier temporaire en 0600 puis renommage, et verrou qui refuse un second relais, car deux relais révoqueraient la session. Tester les droits et le verrou.
- [x] **Step 5:** `connexion <adresse>` exige HTTPS (sauf `127.0.0.1`), ouvre le navigateur et affiche le nom du compte. `etat` affiche le nom, l'expiration et la version du serveur, jamais un jeton, et signale sans bloquer un serveur plus récent que 0.14.2. `deconnexion` révoque aussi la session sur le serveur par `DELETE /api/v1/auths/sessions/{id}`. Commit `Sign in to Open WebUI and keep the session`.

### Task 3: Appel Realtime et premier essai réel

**Files:** Create: `call/Bridge.kt`, `call/Pcm.kt`, `call/Call.kt` (prise et réponse vocale seulement), `mac/…/Trial.kt` (commande `essai`).

**Interfaces, Consumes:** `Session.token`. **Produces:** `class Bridge` (`suspend fun open(auth: Auth): Ready`, `events: Flow<JsonObject>`, `fun send(command: Command)`, `suspend fun close()`) ; `Command` scellé, un cas par commande autorisée ; `class Call` avec `fun startTake()`, `fun audio(pcm16k: ByteArray)`, `suspend fun endTake(): Take`, `fun respond(take)`, `suspend fun discard()`, `suspend fun close()` et `events: Flow<CallEvent>` (réponse commencée, texte dit, son, fin, fonction demandée, appel fermé). `Take` est `Understood(text, lastItemId, itemIds)`, `NotUnderstood` ou `Unavailable`.

- [x] **Step 1:** écrire les tests de `Pcm` : durée conservée, sinus de 1 kHz intact, continuité entre deux blocs.
- [x] **Step 2:** écrire un faux serveur Realtime de test, qui refuse toute commande que `CallProtocol.command` refuserait. Il sert aux tâches 3 à 9, donc il est dans les `testFixtures` de `relay`, que `mac` peut lire. Il ferme aussi l'appel si une réponse est demandée pendant qu'une autre est active.
- [x] **Step 3:** écrire les tests de l'appel : voix gardée avant `bridge.ready` ; règles 1, 2, 3, 11 et 14 ; dernier morceau détecté après `send` ; phrase courte pendant une ouverture lente ; transcriptions dans le désordre ; `bridge.ping` toutes les 10 secondes et fermeture après 45 secondes sans réponse ; trois essais en 6 secondes si l'appel est refusé.
- [x] **Step 4:** écrire le code, voir passer les tests.
- [x] **Step 5:** écrire `essai <fichier.wav>…` : il ouvre un appel sans conversation, envoie chaque fichier comme une prise, et affiche les types d'événements, les délais et la transcription à l'écran, sans rien écrire dans le compte. À une demande de fonction, il répond `bridge.result` avec `cancelled`. Il signale toute réponse arrivée sans demande.
- [x] **Step 6:** commit `Run a Realtime call`.
- [x] **Step 7 (agent principal, avec supergeoff) :** supergeoff lance `connexion` et approuve dans son navigateur. L'agent produit deux phrases avec la commande `say` de macOS, dont une coupée par une pause de 3 secondes, puis lance `essai`. **Attendu :** l'appel s'ouvre, chaque phrase donne une seule réponse, et la phrase coupée est réunie. Si la connexion ou la réunion échoue, le plan s'arrête ici et le design prévoit le repli.

### Task 4: Conversations et demandes au modèle

**Files:** Create: `webui/WebUi.kt`, `webui/History.kt`.

**Interfaces, Consumes:** `Session.token`. **Produces:** `class WebUi` avec `config()`, `models()`, `settings()`, `recent(limit = 10)`, `chat(id)`, `create(…)`, `addMessage(…)`, `saveVoice(…)`, `ask(…): Asked`, `cancel(chatId)`, `title(…)` ; `enum AnswerState { Working, Approval, Completed, Failed, Cancelled }` ; `fun branch(chat)`, `fun answerState(message)`, `fun visibleText(message)`, `fun voiceContext(branch)`.

- [x] **Step 1:** écrire les tests de `History` à partir de messages construits pour l'essai : chaque branche de `getBridgeTurnState`, plus `Cancelled` pour un message terminé avec un élément `incomplete`, texte visible sans les blocs `<details>`, extrait borné à 100 messages, 32 000 caractères par message et 64 000 en tout, mêmes étiquettes que `Chat.svelte`.
- [x] **Step 2:** écrire les tests de `ask` : le corps envoyé contient les champs de `sendMessageSocket` pour un seul modèle. Outils, filtres, skills et fonctions viennent des réglages par défaut du modèle et du compte, comme dans `setDefaults`. `features.voice` vaut `true`. Une conversation existante garde son modèle et sa machine. `recent` demande aussi les conversations épinglées et rangées dans un dossier.
- [x] **Step 3:** écrire les tests d'écriture : seul le nouveau message est envoyé, avec `meta.voice` aux mêmes champs que la page. Une question suit le message courant. Une réponse de la voix seule suit sa question, après les réponses déjà présentes, et porte le modèle vocal dans `model` et `modelName` ; `currentId` relu avant chaque ajout, pour suivre un message écrit entre-temps dans la PWA.
- [x] **Step 4:** écrire le code. Suivi par lecture de la conversation toutes les 700 ms, puis toutes les 2 secondes après 30 secondes. Une panne réseau passagère ne fait pas échouer le travail avant 30 secondes.
- [x] **Step 5:** titre et étiquettes d'une conversation créée par la voix, comme `generateVoiceChatMetadata`, seulement si le titre n'a pas changé. La conversation naît avec « New Chat », et le badge reçoit d'abord le début de la question. Un échec du titre ne touche pas l'échange.
- [x] **Step 6:** `./gradlew check`. Commit `Read and write Open WebUI chats`.

### Task 5: L'appel complet

**Files:** Modify: `call/Call.kt`. Create: `call/Delegation.kt`.

**Interfaces, Consumes:** `Bridge`, `WebUi`. **Produces:** `class Conversation(…)`, qui relie un `Call` à une conversation : `suspend fun take(take: Take.Understood): Flow<TurnEvent>` (`Current`, `Spoken`, `Working`, `Approval`, `Answer`, `Failed`), `fun mute()`, `fun interrupt()`, `suspend fun close()` ; `interface Speaker { fun play(pcm24k: ByteArray); fun stop(); fun playedSamples(): Long; val idle: Flow<Unit> }`.

- [x] **Step 1:** écrire les tests de la délégation, d'après `realtime.ts` : `generate_chat_completion` soumet le texte réuni de la prise, et non les arguments de la voix ; un second appel de fonction pour la même prise reçoit `cancelled` ; `bridge.result` puis `bridge.respond` ; `play_animation` reçoit `unavailable`.
- [x] **Step 2:** écrire un test par règle : 5, 11, 12, 14, 15 et 16. Pour la 12, jouer la suite exacte `mute`, `start`. Pour la 15, couvrir un travail arrêté pendant un outil.
- [x] **Step 3:** écrire le code. La réponse de la voix seule devient un message de l'assistant. Les paroles d'une réponse déléguée sont fusionnées dans `meta.voice` du message du modèle.
- [x] **Step 4:** `./gradlew check`. Commit `Hand spoken requests to the chat model`.

### Task 6: Le téléphone

**Files:** Create: `Phone.kt`, `Texts.kt`.

**Interfaces, Consumes:** `Conversation`, `WebUi`, `ToPhone`, `FromPhone`. **Produces:** `class Phone(…)` avec `fun connected(session: String)`, `fun receive(message: ToPhone)`, `fun audio(turn: Int, pcm16k: ByteArray)`, `val messages: Flow<FromPhone>`, `fun lost()`.

- [x] **Step 1:** écrire un test par règle : 4, 6 à 10, 13, 17 et 18, avec le faux serveur et une horloge simulée. Reprendre les cas des tests de `phone.rs` et de `runtime/tests.rs`.
- [x] **Step 2:** écrire les tests des pannes : réseau absent, appel refusé, session expirée, échec du modèle, approbation, travail venu d'une autre page.
- [x] **Step 3:** écrire le code. Un seul fil d'exécution (acteur à coroutine) possède l'état.
- [x] **Step 4:** textes envoyés au badge : mêmes limites que le téléphone fictif, coupe entre deux mots, dates « Aujourd'hui », « Hier », « Il y a 2 jours », « La semaine dernière », « Il y a 2 semaines », comme dans la maquette, à l'heure locale.
- [x] **Step 5:** `./gradlew check`. Commit `Lead the conversation for the badge`.

### Task 7: Programme du Mac

**Files:** Create: `mac/…/Server.kt`, `mac/…/Speaker.kt`. Modify: `mac/…/Main.kt` (commande `relais`, par défaut), `README.md`.

**Interfaces, Consumes:** `Phone`, `Speaker`.

- [x] **Step 1:** écrire les tests du serveur : écoute sur `127.0.0.1` seulement ; `Origin` autre que `http://127.0.0.1:8765` refusé, absence d'`Origin` et `Host` inattendu compris ; une seule page à la fois, la nouvelle remplace l'ancienne avec le code 4002 ; message trop long ou binaire trop court refusé ; reprise par la règle 9.
- [x] **Step 2:** écrire le code, voir passer les tests.
- [x] **Step 3:** écrire `Speaker` avec `javax.sound.sampled` sur la sortie par défaut du Mac, avec un tampon de 100 ms au plus. La position vient de la ligne audio, pour que la part entendue soit juste. Un périphérique absent donne `can_replay` à `false`, sans arrêter le relais.
- [x] **Step 4:** réglages dans `reglages.json` : modèle des nouvelles conversations et durée d'inactivité. Sans réglage, prendre le modèle par défaut du compte, puis celui du serveur, puis le premier de la liste, en écartant un modèle absent de `/api/models`.
- [x] **Step 5:** écrire le README : installation, `connexion`, `relais`, où sont les fichiers, comment tout effacer. Commit `Run the relay on the Mac`.

### Task 8: La page reliée au relais

**Files:** Create: `board-web/src/badge/relay.rs`, `board-web/www/badge-relay.js`. Modify: `board-web/Cargo.toml` (serde_json), `runtime.rs`, `mod.rs`, `badge.html`, `badge.js`, `capture-worklet.js`, `scripts/web.sh` (rien si inutile).

**Interfaces, Produces:** `struct RelayPhone` qui implémente `Phone` ; fonctions `badge_phone(relay: bool)`, `badge_relay_link(open: bool)`, `badge_relay_receive(text: &str) -> bool`, `badge_relay_take() -> Option<String>`.

- [x] **Step 1:** écrire les tests de `RelayPhone` : chaque message dans les deux sens, texte invalide ignoré, et hors liaison : un `start` remplace tout `start` ou `send` en attente, un `send` n'est gardé qu'avec son `start`, un `discard` retire les deux.
- [x] **Step 2:** écrire le code. Changer de téléphone recrée le badge, pour ne mélanger ni conversations ni numéros de tour, puis lui rend la batterie, l'USB et la sortie du son.
- [x] **Step 3:** voix : contexte audio à 16 kHz pour le micro, blocs binaires, 30 secondes gardées au plus tant que la liaison n'est pas prête. À la fermeture du micro, le worklet rend le bloc entamé et confirme, et `send` ne part qu'ensuite, pour ne pas perdre la fin de la phrase. Au retour de la liaison, l'ordre est `start`, voix gardée, puis `send`. Un `discard` vide la voix gardée.
- [x] **Step 4:** page : le choix « Relais du Mac » devient actif. Il masque la liste des pannes, demande le micro, et indique « Relais non lancé » avec la commande à taper si la liaison échoue. Nouvel essai toutes les 2 secondes, sauf après 4001 et 4002 : la page dit alors pourquoi et propose « Reprendre ici ». Ouverte par une autre adresse que `127.0.0.1:8765`, elle le signale au lieu d'annoncer un relais absent. La phrase sur le micro dit que la voix part vers Open WebUI avec le relais. La CSP autorise seulement `ws://127.0.0.1:8766` en plus. Ne pas toucher à `index.html`.
- [x] **Step 5:** la démonstration utilise `capture-worklet.js` : son comportement ne change pas. Lancer les trois suites, `fmt`, clippy et `web.sh --build`. Commit `Connect the badge page to the relay`.

### Task 9: Essai de bout en bout sans compte

**Files:** Create: `mac/src/test/…/EndToEndTest.kt`. Le script Chrome reste hors des dépôts.

- [x] **Step 1:** lancer le vrai programme du Mac contre le faux Open WebUI et un `Speaker` muet, puis jouer par la liaison locale : deux questions enchaînées, une pause, BOOT pendant l'écoute, PWR pendant la voix, changement de conversation, liaison coupée 5 puis 15 secondes, appel de 14 minutes en temps simulé.
- [x] **Step 2:** ouvrir la page dans Chrome sans interface, muet, avec un micro factice qui lit un fichier de voix, reliée à ce faux serveur. La page vient du serveur déjà ouvert sur le port 8765, et le port 8766 doit être libre. **Attendu :** écran Réponse, console vide, aucun message perdu.
- [x] **Step 3:** passer `quality-gates` sur les deux dossiers, `scripts/check-private.sh` sur la page et une recherche équivalente sur le relais, puis la relecture finale des deux branches. Commit des corrections.

### Task 10: Essai réel et validation

Réservée à l'agent principal et à supergeoff.

- [x] **Step 1:** l'agent pose une question par la page, avec une voix produite par `say`, dans une conversation neuve. Il relit la conversation par l'API et vérifie l'ordre des messages, le modèle, `meta.voice` et le titre.
- [x] **Step 2:** il recommence dans cette même conversation, avec une question qui demande un outil, puis avec une interruption.
- [x] **Step 3:** supergeoff pose deux questions avec sa voix, change de conversation et retrouve les échanges dans la PWA. C'est la validation prévue par le design.
- [x] **Step 4:** noter les délais mesurés dans le document Findings et l'avancement sur la carte Kaneo. Les conversations d'essai sont supprimées seulement si supergeoff le demande.
- [x] **Step 5:** déplacer les deux plans terminés dans `docs/archive/`. La fusion, le nom de l'application et la publication sont décidés par supergeoff.
