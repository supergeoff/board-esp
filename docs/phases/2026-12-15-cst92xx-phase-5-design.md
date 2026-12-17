# Phase 5 : tactile CST92xx et Slint sur la Waveshare 1.75C

## Résultat attendu

Sur la Waveshare ESP32-S3 Touch AMOLED 1.75C, un bouton Slint réagit au doigt pendant que le disque jaune poursuit son animation. Le moniteur série montre les transitions du pointeur et la télémétrie de l’AXP2101. Le but est de retrouver le fonctionnement de `02_lvgl_demo_v9` en Rust `no_std`, sans réécrire le pilote tactile ni le partage du bus. La base est la phase 4 (`ac32a4e`).

## Approches

- **Interruption GPIO11 et bus partagé Embassy, choix validé.** Comme dans la démo ESP-IDF, un signal réveille la lecture du tactile et chaque pilote dispose de son accès au bus. Le passage du transport AXP2101 en async est nécessaire pour conserver les deux pilotes sur le même contrôleur.
- **Interrogation périodique par une tâche propriétaire, écartée.** Elle impose des lectures au repos et lie la cadence du tactile à celle du PMIC. De plus, le pilote CST92xx garde son transport et sa configuration après initialisation.
- **Portage du pilote C, écarté.** Il reproduirait les délais et reprises propres au C mais dupliquerait le protocole déjà fourni par `cst92xx`. La compatibilité sur cette dalle sera mesurée, pas déduite de la ressemblance des API.

## Du matériel à Slint

Un seul I2C1 async (`esp-hal 1.3.0`) utilise SDA GPIO15 et SCL GPIO14 à 100 kHz. Le délai logiciel configuré reste de 5 ms par transaction. Deux `I2cDevice` d’`embassy-embedded-hal 0.6.0` partagent le même mutex `embassy-sync 0.8.0`. Aucun verrou ne couvre une temporisation, une attente GPIO ou un rendu. L’AXP2101 (`0x34`) conserve sa sonde d’identité et ses lectures toutes les 5 s, sans écriture de configuration. Les valeurs, les erreurs et le format série de la phase 4 restent inchangés.

Les deux tâches I2C tournent sur un exécuteur Embassy dans un thread `esp-rtos` de priorité supérieure à celle du thread Slint. Une image complète prend au moins 21,7 ms sur le bus QSPI à 40 MHz : si les tâches partageaient l’exécuteur Slint, un rendu bloquant pourrait retarder une transaction au-delà de ses 5 ms. Le thread I2C reste sur le même cœur que Slint et peut le préempter. Après chaque rapport, la tâche tactile laisse 1 ms hors verrou pour que l’AXP2101 et Slint puissent avancer même si les interruptions s’accumulent. Cette pause ne déclenche aucune lecture en l’absence d’une interruption.

Le pilote `cst92xx = "=0.2.4"` en mode async prend en charge `0x5A`, le reset GPIO2 (10 ms bas puis 100 ms haut), la lecture des attributs et le décodage des rapports. Après `init()`, journaliser le modèle et la résolution. Utiliser `TouchConfig` pour viser 466 × 466, sans permutation des axes et avec les deux miroirs du BSP. Borner ensuite chaque axe à 465, car le pilote accepte la borne supérieure incluse. Confirmer l’orientation sur les deux axes physiques avant de l’entériner.

Le front descendant de GPIO11 réveille la lecture. Comme le sémaphore binaire de l’adaptateur LVGL, un signal Embassy peut regrouper des notifications rapprochées. Il ne remplace pas la file des événements déjà décodés. Aucune lecture tactile périodique au repos. Le pilote Rust lit 15 octets par `write_read` et acquitte les rapports non nuls. Le pilote C sépare les opérations avec 2 ms d’attente et prévoit des reprises. En cas d’écart sur carte, conserver la trace avant de proposer une adaptation.

## Contrat d’interface et erreurs

La scène actuelle conserve son animation et gagne une seule cible centrée sous sa trajectoire. Un appui change la couleur du bouton, le relâchement la rétablit. Un indicateur de position suit le doigt pour vérifier les axes. La boucle Slint 1.19.1 est seule à envoyer les `WindowEvent` avant le dessin. Un premier contact produit `PointerPressed`, un changement de position `PointerMoved` et un rapport vide `PointerReleased` à la dernière position, puis `PointerExited`. Un maintien immobile ne répète pas l’appui. Le pointeur suit un seul identifiant, sans saut vers un second doigt. Le silence entre deux interruptions ne vaut pas relâchement.

Choix d’intégration proposés : conserver les événements dans une file Embassy bornée, annuler le contact sur erreur de lecture par `PointerExited` sans fabriquer de clic, puis attendre une nouvelle interruption. Si l’initialisation échoue ou si la résolution est nulle, signaler le problème et poursuivre sans tactile. Un échec du PMIC ne doit pas désactiver le tactile. Une erreur de configuration du bus ne doit pas empêcher l’affichage. Aucun changement du chemin PSRAM/RGB565, du CO5300, du SPI2/QSPI à 40 MHz ou du document Master. Les gestes multipoints et le réglage des rails sont hors périmètre.

## Vérification

Les tests hôte couvrent les transactions AXP2101, les transitions du pointeur, les limites et les erreurs. Compiler la cible Xtensa en release avec le verrou Cargo. Après accord distinct pour le flash sur COM3, contrôler les appuis brefs, le maintien, les glissements horizontaux et verticaux, puis la fin du contact. Vérifier l’absence de bouton bloqué, la télémétrie sur au moins trois relevés et au moins 20 images/s dans trois fenêtres consécutives pendant les gestes. Un succès de compilation ne valide pas la dalle.

## Références

- [Démo Waveshare ESP-IDF](https://github.com/waveshareteam/ESP32-S3-Touch-AMOLED-1.75C/tree/c2f5ee1bc721417e126f26630eef7ad45d19d56c/examples/esp-idf/02_lvgl_demo_v9), `main/main.c` et composants locaux `esp32_s3_touch_amoled_1_75c.c` (configuration BSP), `esp_lcd_touch_cst9217.c` et `esp_lv_adapter_input_touch.c` (fonction `lvgl_touch_read`).
- [CST92xx 0.2.4](https://docs.rs/cst92xx/0.2.4/cst92xx/), [I2cDevice async](https://docs.rs/embassy-embedded-hal/0.6.0/embassy_embedded_hal/shared_bus/asynch/i2c/struct.I2cDevice.html), [WindowEvent](https://docs.rs/slint/1.19.1/slint/platform/enum.WindowEvent.html).
- [Contrat de télémétrie de la phase 4](2026-12-15-axp2101-phase-4-design.md).
