# Phase 16 : batterie et veille

## Objectif et geste

Un objet sur batterie doit montrer ce qu'il lui reste d'énergie et ne presque rien consommer quand personne ne l'utilise. La phase 16 affiche la charge, endort la carte, la réveille au toucher ou par un bouton, et compare la consommation en veille d'un firmware Rust esp-hal à celle d'un programme C équivalent.

Le geste de validation est le suivant. supergeoff appuie sur « Veille » : l'écran s'éteint. Un toucher rallume la carte, puis BOOT et PWR font de même après deux nouvelles mises en veille. Le volume réglé et le dernier enregistrement sont toujours là. Un multimètre en série sur la batterie donne le courant en veille, avec le firmware Rust puis avec le programme C.

Les fonctions déjà validées ne changent pas, à l'exception de la polarité de PWR au démarrage, décrite plus bas.

## État de départ

- `src/axp2101.rs` lit la présence de la batterie, son pourcentage et l'étape de charge. La tâche `poll_axp2101` (`main.rs`) les écrit dans le journal toutes les 5 secondes, sans les afficher. Le firmware n'écrit jamais dans l'AXP2101.
- La puce de l'écran sait dormir : le pilote CO5300 expose `display_off` et `sleep_in`.
- Les trois sources de réveil arrivent sur des broches que l'ESP32-S3 surveille en veille profonde : le tactile sur GPIO 11 (niveau bas), BOOT sur GPIO 0 (niveau bas) et PWR sur GPIO 3 (niveau haut). `esp-hal` 1.3.0 répartit seul ces niveaux différents entre `ext0` et `ext1`, à condition que chaque broche ait `WakeupConfig::low_power_path` et soit mise à l'écoute de son niveau (`listen`) juste avant la veille.
- Le volume et le dernier enregistrement survivent à un redémarrage depuis la phase 15. Une mise à jour OTA vide déjà les sauvegardes en attente avant de redémarrer (`persist::queued_job`, `persist::flush_volume`).
- `watch_button` apprend le niveau de repos de PWR au démarrage. Si PWR est encore enfoncé quand la carte se réveille, le firmware prend l'appui pour le repos et inverse le bouton.

Trois constats viennent du matériel et de l'exemple du fabricant :

- Ni XPowersLib ni l'exemple Waveshare ne lisent un courant dans l'AXP2101 : son convertisseur donne des tensions et une température. La consommation se mesure donc avec un appareil externe.
- Aucun exemple Waveshare n'endort l'ESP32. La référence C est à écrire.
- L'écran, le tactile, l'IMU et l'ESP32 partagent le rail DCDC1. Seul ALDO1, qui alimente la partie analogique de l'audio, se coupe à part.

## Approches

- **Veille profonde.** L'ESP32 s'éteint presque entièrement et redémarre au réveil. L'état utile est déjà en flash. L'écran s'allume après un démarrage complet et le Wi-Fi se reconnecte.
- **Veille légère.** Le programme reprend où il était. La PSRAM reste alimentée, et il faut suspendre puis relancer la radio, l'I2S, l'écran et deux exécuteurs, alors que le tas interne n'a presque plus de marge depuis la phase 14.
- **Extinction par l'AXP2101.** Presque tout est coupé, mais seul PWR rallume la carte. Le réveil au toucher demandé par le plan est impossible.

**L'agent a recommandé la veille profonde, et supergeoff l'a retenue** avec une mesure au multimètre en série sur la batterie.

## Conception

Les choix qui suivent sont ceux de l'agent, sauf mention contraire.

**Affichage de la batterie.** L'écran principal montre le pourcentage et l'état de charge : « Batterie 87 % », « Batterie 87 %, en charge » ou « Sans batterie ». Une lecture I2C en échec affiche « Batterie inconnue ». La tâche `poll_axp2101` publie sa mesure, avec en plus la présence de l'USB (registre 0x00, bit 5) et le sens du courant (registre 0x01, bits 6 et 5 : 01 en charge, 10 en décharge).

**Entrée en veille.** Deux chemins mènent à la même fonction :

- Le bouton « Veille », sur l'écran Mise à jour, agit que la carte soit sur USB ou sur batterie. Une veille refusée affiche son motif.
- La veille automatique part après deux minutes sans toucher ni appui, seulement si la dernière mesure réussie indique une batterie présente et pas d'USB. Sur USB, la carte reste allumée, pour garder le port série pendant le développement.

**Blocages.** La carte ne s'endort pas pendant une recherche de mise à jour, un téléchargement ou une installation, tant que l'image attend le verdict de son autotest, pendant une prise, une relecture, un chargement ou un bip, pendant l'essai de coexistence, ni pendant une connexion Wi-Fi que l'utilisateur vient de demander, que le réseau soit ouvert ou protégé. Ce dernier état vient de `net`, car l'écran ne suit pas toutes les connexions. Le bip n'a pas d'état lisible aujourd'hui, donc la tâche audio en publie un. La fin d'un blocage relance le délai de deux minutes. Un téléphone connecté en BLE ne bloque pas la veille : la liaison se coupe et le téléphone devra se reconnecter.

**Séquence d'endormissement.** La demande passe par la tâche de contrôle du réseau, qui possède la flash. Hors de portée du Wi-Fi, cette tâche passe la plupart de son temps à chercher le réseau enregistré ou à demander l'heure, avec des attentes de 30 secondes. Une demande de veille interrompt ces attentes. Si la radio n'a pas démarré, la tâche n'existe pas et rien n'est à sauvegarder, comme en phase 15 : la veille continue sans elle. La séquence est la suivante :

1. Elle écrit le volume et l'enregistrement en attente. Une écriture en échec est journalisée et n'empêche pas la veille, comme avant une mise à jour OTA.
2. L'interface arrête le rendu, puis envoie `display_off` et `sleep_in` à l'écran.
3. L'IMU passe en arrêt, l'amplificateur reste coupé, puis ALDO1 est coupé. Le tactile reste actif, car son pilote ne connaît que la réinitialisation pour le sortir de veille.
4. Le firmware attend que les trois broches de réveil soient au repos, sinon la carte se réveillerait aussitôt. Si une broche n'y revient pas en 5 secondes, il redémarre la carte et journalise la broche.
5. Il met l'amplificateur à l'arrêt (GPIO 46 bas), puis verrouille à leur niveau haut les sorties GPIO 2 (réinitialisation du tactile) et GPIO 1 (réinitialisation de l'écran). Sans ce verrou, l'ESP32 cesse de piloter ces broches en veille, et le tactile pourrait rester en réinitialisation. `esp-hal` les libère au démarrage. GPIO 46 n'a pas besoin de verrou : le schéma montre une résistance de 10 kΩ vers la masse (R31) sur la commande de l'amplificateur.
6. Il entre en veille profonde avec les trois broches armées, par `sleep_deep_with_rejection`. Si un appui arrive au dernier moment, la puce refuse la veille et la fonction rend la main : le firmware redémarre alors la carte, ce qui équivaut à un réveil. Le GPIO 11 reçoit la résistance de tirage interne vers le haut, car le schéma ne permet pas de confirmer une résistance externe.

**Écriture dans l'AXP2101.** Couper ALDO1 est la première écriture du projet dans cette puce. Elle ne change que le bit 0 du registre 0x90, par lecture puis réécriture, et ne touche ni à la tension ni aux autres rails. Au démarrage, le firmware remet ce bit à 1 avant d'initialiser l'audio s'il est à 0, puis attend que le rail soit établi. Si cette écriture échoue, le firmware continue sans audio et le journal le dit. Le retour à une version antérieure à la 0.6.0 après une veille ne pose pas de problème, car un réveil de la 0.6.0 a déjà rétabli le rail.

**Réveil.** Le réveil est un démarrage normal. Le firmware journalise la broche qui l'a causé et le temps écoulé entre le démarrage du programme et la première image. Comme le port USB disparaît pendant la veille, cette ligne est répétée 10 secondes après le démarrage, pour que le moniteur série la reçoive.

**Polarité de PWR.** Le schéma et les essais de la phase 6 donnent un niveau haut à l'appui. Le firmware utilise cette valeur fixe au lieu de l'apprendre au démarrage. Un bouton encore enfoncé au démarrage n'est pas compté comme un appui : seul l'appui suivant l'est. Le réveil par BOOT ou PWR ne change donc pas le volume.

**Inclinaison après un réveil.** Le firmware mesure à chaque démarrage la position de repos de l'IMU pendant 2 secondes. Après un réveil au toucher, la carte est souvent en main, et le disque peut donc être décalé jusqu'au démarrage suivant. La phase accepte cette limite.

**Référence C.** Un programme ESP-IDF minimal, dans `reference-c/veille/`, est compilé avec l'image `espressif/idf:v6.1` déjà figée pour le bootloader. Il met la carte dans le même état que le firmware Rust (écran en veille, tactile actif, IMU arrêté, amplificateur et ALDO1 coupés), verrouille les mêmes sorties, arme les mêmes trois broches et entre en veille profonde 10 secondes après le démarrage. Il ne démarre ni Slint, ni la radio, ni l'audio : la comparaison porte sur la veille, pas sur le fonctionnement. Chaque programme garde le mode de veille profonde que sa plateforme choisit par défaut. `esp-hal` choisit un mode plus économe qu'ESP-IDF, et les Findings le précisent à côté des deux valeurs. Il est flashé dans `ota_0` avec la même table de partitions, si bien que `nvs` et `storage` restent intacts. Le firmware Rust est ensuite reflashé.

**Version.** Le firmware passe en version 0.6.0. La table de partitions ne change pas.

**Hors de cette phase.** Sont exclus la veille légère, la baisse de luminosité avant la veille, le réveil par minuteur ou par mouvement, l'extinction par l'AXP2101, le réglage du délai à l'écran, le réglage du chargeur, l'estimation d'autonomie et la mise en veille du tactile.

## Laissé au constructeur

- La place de la ligne de batterie et du bouton « Veille » dans `ui/phase3.slint`, sans chevauchement ni retrait d'un élément existant.
- Le passage des demandes entre la tâche de contrôle, l'interface et la tâche des entrées, qui possède les broches et le bus I2C.
- La façon d'arrêter l'IMU, par la crate `qmi8658` ou par ses registres.
- L'arrêt de la radio avant la veille, selon ce que demande `esp-radio`.
- Le découpage des fonctions pour rester sous une complexité de 10.

## Validation

Sur le Mac, des tests hôte couvrent la logique pure : la décision de veille (délai, chaque blocage, USB présent, mesure absente), le bouton enfoncé au démarrage, les textes de batterie, le décodage des registres 0x00 et 0x01, et l'écriture d'ALDO1 qui préserve les autres bits. Les compilations par défaut, `nlms` et `ota-broken` doivent réussir, ainsi que le formatage et les contrôles de qualité. Un agent relit le code avant tout flash.

Sur la carte, chaque flash demande un accord distinct de supergeoff. La validation suit cet ordre :

1. **Réveil d'abord.** Une première version ne contient que la séquence de veille et le réveil. Elle vérifie que le verrou des sorties tient, que le tactile actif lève bien son signal quand l'ESP32 dort, et que BOOT, qui sert aussi à choisir le mode de démarrage, ne fait pas entrer la carte en mode de flash au réveil. Si le toucher ne réveille pas la carte alors que les sorties sont verrouillées, la phase s'arrête et l'approche revient devant supergeoff.
2. **Firmware complet, sur USB.** Le bouton « Veille », les trois réveils, le volume et l'enregistrement conservés sont vérifiés une fois.
3. **Mesure Rust.** L'USB est débranché et le multimètre est en série sur la batterie. Il reste sur un calibre en milliampères du début à la fin : le démarrage demande un courant que le calibre en microampères ne laisse pas passer sans chute de tension, et changer de calibre coupe l'alimentation sur beaucoup d'appareils. La valeur est lue une minute après l'extinction de l'écran, qui vient de la veille automatique, déjà vérifiée du même coup.
4. **Mesure C.** Le programme C est flashé, puis mesuré de la même façon avec la même batterie.

Les Findings reçoivent les deux courants, le calibre et sa résolution, la tension de la batterie au moment de chaque mesure, le temps entre le réveil et la première image, et la hausse de la taille du firmware. Si le courant est sous la résolution du calibre, les Findings donnent cette limite et non une valeur.
