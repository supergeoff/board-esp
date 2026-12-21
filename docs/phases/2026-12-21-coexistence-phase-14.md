# Phase 14 : coexistence du Wi-Fi, du Bluetooth, de l'écran et de l'audio

## Objectif et geste

La phase répond au jalon du plan qui suit la phase 14 : la mémoire interne de l'ESP32-S3 doit suffire quand la radio, l'affichage et l'audio travaillent en même temps. Si elle ne suffit pas, des tampons seront réduits ou déplacés en PSRAM, mais cette décision se prend après la mesure, avec supergeoff, et ne fait pas partie de la phase.

Le firmware gagne un essai de coexistence de dix minutes, lancé depuis l'écran. Pendant l'essai, la carte produit elle-même une charge régulière sur le Wi-Fi, l'audio et l'écran, alors qu'un téléphone reste connecté en Bluetooth LE avec nRF Connect. Elle compte les coupures, relève le minimum de mémoire interne libre et affiche un verdict à la fin. Le même essai peut être relancé après les phases 15 et 16, sur une image installée par OTA, sans flash USB.

Les fonctions déjà validées ne changent pas : affichage, tactile, boutons BOOT et PWR, inclinaison, télémétrie AXP2101, bip, enregistrement des deux micros, Wi-Fi, heure, mise à jour OTA avec retour arrière et volume en BLE.

## État de départ

Les Findings de la phase 13 donnent le tas interne de la v0.3.1 après les connexions Wi-Fi et BLE : la région récupérée de 64 Kio n'a plus que 180 à 384 octets libres, et la région de 36 Kio en a 22 088. La carte a déjà tourné plus d'une heure avec le Wi-Fi et le BLE connectés, mais sans trafic régulier, sans audio et avec un écran presque immobile. Le risque nouveau vient donc de la charge simultanée : le trafic Wi-Fi alloue des tampons de paquets dans la mémoire interne, et ces relevés ponctuels ne montrent pas le minimum atteint pendant une poignée de main TLS.

Le tas global place la PSRAM en premier, puis les deux régions internes (`src/bin/main.rs`). Slint et les allocations ordinaires vont en PSRAM. Les blocs radio d'esp-radio demandent de la mémoire interne et tombent dans les deux régions internes. Les tampons DMA de l'audio et de l'écran sont statiques et ne passent pas par le tas.

## Approches

**Production de la charge.** supergeoff a choisi un mode d'essai lancé depuis l'écran, qui produit la charge automatiquement et affiche compteurs, minimum de mémoire et verdict. Il rend la mesure reproductible d'une version à l'autre, au prix de plus de code. Un essai manuel, où le firmware n'ajoute que des compteurs pendant que supergeoff joue des bips et lance des recherches de mise à jour, aurait demandé peu de code, mais la charge aurait varié d'un essai à l'autre. Un firmware d'essai séparé, activé par une feature de compilation comme `ota-broken`, aurait évité un bouton de plus, mais chaque essai aurait demandé un flash USB.

**Trafic Bluetooth.** supergeoff a choisi la connexion seule : le téléphone reste connecté sans rien lire, et la carte compte les déconnexions. Même sans données, le contrôleur échange un paquet à chaque intervalle de connexion, ce qui sollicite déjà le partage de l'antenne avec le Wi-Fi. Des notifications du volume auraient fait circuler des données réelles, mais elles demandaient une fonction BLE nouvelle à écrire et à valider. Des lectures à la main depuis nRF Connect auraient fait dépendre le trafic des gestes de supergeoff.

## Conception

**Lancement.** L'écran Mise à jour gagne un bouton « Essai 10 min ». L'essai ne démarre que si le Wi-Fi a une adresse et que l'heure réseau est connue, et si le BLE est à l'état connecté. Sinon, le bouton affiche la raison du refus en une ligne (« Wi-Fi non connecté », « Téléphone BLE non connecté ») et rien ne démarre. Au lancement, la carte affiche l'écran d'essai. Un bouton « Arrêter » interrompt l'essai, et sinon l'essai s'arrête seul après dix minutes. Une recherche ou une installation de mise à jour en cours empêche le lancement, et le bouton d'installation reste inactif pendant l'essai.

**Charge Wi-Fi.** Toutes les 15 secondes, la carte refait la requête HTTPS d'heure de la phase 11, avec une connexion TCP et une poignée de main TLS complètes à chaque fois, soit environ 40 requêtes pendant l'essai. La requête passe par la tâche de contrôle du réseau, comme les autres commandes de `net::Command`, pour ne pas ouvrir de second socket TCP. C'est une commande propre à l'essai, qui appelle directement la requête d'heure (`https_time`) et ne passe pas par la machine d'états de `net_state` : un échec de l'essai ne fait donc pas basculer la ligne d'état Wi-Fi en erreur, ne lance pas la reprise de 30 secondes et ne bloque pas la recherche de mise à jour. En cas de succès, l'heure reçue met l'horloge à jour par `set_clock`. Une requête que la tâche de contrôle refuse parce qu'elle est déjà occupée, par exemple par la recherche automatique de mise à jour, est comptée à part comme « sautée », sans être un échec, et l'essai réessaie au créneau suivant (choix de l'agent). La recherche de mise à jour n'est pas utilisée, parce que l'API GitHub limite les appels sans jeton à 60 par heure.

**Charge audio.** Un cycle se répète pendant tout l'essai : une prise de 5 secondes avec les deux micros, sa relecture en A puis en B, puis un bip. Le cycle réutilise les fonctions de la phase 10 (`audio::press`, `audio::release`, `audio::request`) au volume courant. Si le volume vaut 0, l'essai le passe à 1 pour sa durée, puis rend le volume d'origine à la fin. Dans la compilation `nlms`, la prise ordinaire est désactivée et une demande de bip lance une campagne de diagnostic NLMS entière. L'essai y est donc indisponible : le bouton affiche « Essai indisponible (nlms) » et rien ne démarre (choix de l'agent, car cette compilation sert au diagnostic et n'est pas publiée).

**Charge écran.** L'écran d'essai montre le compte à rebours, les compteurs et un élément qui bouge en continu, pour que Slint redessine à chaque image. Sans cet élément, l'écran ne se redessinerait qu'au changement d'une valeur et l'affichage ne chargerait presque rien. La cadence est relevée par `frame_stats` comme aujourd'hui, et l'essai garde la plus basse cadence mesurée sur une fenêtre.

**Bluetooth.** Le téléphone reste connecté avec nRF Connect et ne lit rien. La carte compte chaque passage de l'état connecté à un autre état pendant l'essai.

**Mesure de mémoire.** Toutes les 100 ms, l'essai lit les statistiques des deux régions internes du tas (`esp_alloc::HEAP.stats()`) et garde le minimum d'octets libres de chacune depuis le lancement. La feature `internal-heap-stats` d'esp-alloc est activée, et le pic d'usage global qu'elle donne (`max_usage`, PSRAM comprise) est aussi reporté. Ce pic court depuis le démarrage : le résumé donne sa valeur au lancement de l'essai et à la fin, pour montrer si l'essai l'a dépassé (choix de l'agent). Un relevé toutes les 100 ms peut manquer un pic plus bref, et le résumé le dit.

**Compteurs.** L'essai compte les pertes d'association Wi-Fi, les requêtes HTTPS réussies, échouées et sautées, les déconnexions BLE, les cycles audio terminés et les erreurs audio. Il garde aussi la plus basse cadence d'images.

**Erreur audio.** supergeoff a choisi qu'une erreur audio soit tout bip, toute prise ou toute relecture qui ne va pas au bout. Cela couvre un bip refusé pour démarrage en retard ou expiré avant son envoi, une prise des micros bloquée (« ES7210: capture stalled »), une relecture coupée faute de données à temps (« refill timeout ») ou dont le DMA a échoué ou démarré en retard, ainsi qu'un échec DMA en émission ou en réception (`tx_failed`, `rx_failed`). Un bip refusé parce que les micros sont occupés ou que la file est pleine compte aussi, puisque l'essai ordonne lui-même ses cycles et qu'un tel refus signale un cycle raté. Aujourd'hui ces cas ne sont qu'écrits dans le journal : `audio.rs` et `mic.rs` gagnent un compteur d'incidents que l'essai lit, et chaque incident garde aussi sa ligne de journal. L'autre option, ne compter que les échecs DMA, aurait laissé un essai « réussi » avec des cycles coupés.

**Verdict.** L'essai est « réussi » s'il va jusqu'au bout des dix minutes sans perte d'association Wi-Fi, sans déconnexion BLE et sans erreur audio. Un échec HTTPS isolé est compté et affiché, mais il ne coupe pas la liaison et ne fait donc pas échouer l'essai. Un essai arrêté par « Arrêter » est marqué « interrompu ». La mémoire n'a pas de seuil fixé d'avance : le minimum mesuré va dans les Findings, et le jalon se décide avec supergeoff sur ce chiffre. Une panique pendant l'essai, par exemple sur un manque de mémoire dans esp-radio, fait redémarrer la carte et compte comme un échec ; le journal série en garde la trace.

**Journal.** L'essai écrit une ligne au lancement, une ligne par minute avec les compteurs et les deux minimums, puis un résumé final avec le verdict. Ces lignes suffisent à remplir les Findings sans relire l'écran.

**Écran de fin.** À la fin, l'écran d'essai garde le verdict, la durée, les compteurs et les deux minimums jusqu'à ce que supergeoff le ferme pour revenir à l'écran Mise à jour.

**Version.** Le firmware passe en version 0.4.0. La table de partitions ne change pas.

**Hors de cette phase.** Le déplacement de tampons en PSRAM, la réduction des tampons radio, les notifications BLE et un essai plus long que dix minutes sont exclus. Le résultat de l'essai n'est pas enregistré en flash : il vit dans le journal et dans les Findings.

## Laissé au constructeur

- Le placement des éléments de l'écran d'essai et la forme de l'élément animé, dans `ui/phase3.slint`, sans retirer d'élément existant.
- La forme du module d'essai et la façon dont il commande le réseau, l'audio et la boucle Slint, à condition que la logique de comptage et de verdict soit une fonction pure testable sur le Mac.
- La façon de distinguer une perte d'association Wi-Fi d'un échec de requête, à partir de l'état que tient déjà `net_state`.
- Le découpage des fonctions pour rester sous une complexité de 10.

## Validation

Sur le Mac, des tests hôte couvrent la logique pure de l'essai : le verdict (réussi, échoué, interrompu), le comptage des transitions BLE et Wi-Fi, le suivi du minimum par région, le refus de lancement sans Wi-Fi ou sans téléphone connecté, la distinction entre requête échouée et requête sautée, et la restitution du volume d'origine. Les compilations par défaut, `nlms` et `ota-broken` doivent réussir, ainsi que le formatage et les contrôles de qualité. Un agent relit le code avant tout flash, et chaque flash comme chaque publication demande un accord distinct de supergeoff.

Sur la carte, la phase est validée si les points suivants sont vérifiés :

- Après le flash USB de la version 0.4.0, la carte rejoint le Wi-Fi, affiche l'heure et annonce le BLE comme avant.
- Sans téléphone connecté, « Essai 10 min » refuse de démarrer et affiche la raison.
- Avec nRF Connect connecté, l'essai démarre, l'élément animé bouge, les bips et les relectures s'entendent en boucle, et le compteur de requêtes HTTPS avance toutes les 15 secondes.
- L'essai va au bout des dix minutes et affiche « réussi » : aucune perte d'association Wi-Fi, aucune déconnexion BLE, aucune erreur audio.
- Après l'essai, nRF Connect lit encore le volume et une recherche de mise à jour aboutit.
- Un second essai, arrêté par « Arrêter » au bout d'une minute, affiche « interrompu ».
- Le journal contient les lignes par minute et le résumé, et les minimums de mémoire de chaque région, le pic global et la plus basse cadence sont reportés dans les Findings.

Le minimum de la mémoire interne ouvre ensuite la décision du jalon avec supergeoff. La version 0.4.0 validée peut être publiée en release, si supergeoff le décide, pour que la carte la reçoive aussi par OTA.
