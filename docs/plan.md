# Plan du POC : ESP32-S3-Touch-AMOLED-1.75C en Rust avec Slint

Ce plan reprend le document Google « Plan POC Rust et Slint ». Kaneo suit l’avancement et le document Findings conserve les mesures. Les descriptions de phases indiquent leurs objectifs, pas leur statut. La phase 7 est reportée à la fin du POC, avant le bilan de la phase 18 ; les critères impliquant le simulateur seront vérifiés à ce moment-là.

## 1. Objectifs

| Objectif | Description |
| --- | --- |
| Parité matérielle | Tout le matériel de la carte fonctionne en Rust, avec une chaîne de compilation et de flash équivalente à celle du C. |
| Simulateur web | Le même code d'application tourne dans une page web, avec l'écran, le tactile, l'audio et les capteurs remplacés par ceux du navigateur. |
| Mise à jour à distance | Un nouveau firmware se déploie par Wi-Fi, avec retour automatique à la version précédente en cas d'échec. |

## 2. Cadre technique

| Sujet | Choix |
| --- | --- |
| Couche matérielle | Rust avec esp-hal 1.3.0, esp-rtos 0.5.0 et Embassy, sans ESP-IDF. Ce couple de versions est validé sur la carte. |
| Interface graphique | Slint, sur la carte et dans le navigateur |
| Licence | GPLv3, ce qui suppose un projet publié en open source. La licence gratuite Royalty-free de Slint exclut l'embarqué. |
| Poste de travail | Windows natif, avec WSL2 et usbipd en repli |
| Référence | Exemples ESP-IDF du dépôt Waveshare, flashés une fois pour comparer |
| Source des mises à jour | Releases GitHub du projet, lues en HTTPS par le firmware |

## 3. Structure du dépôt

| Dossier | Contenu | Cible |
| --- | --- | --- |
| ui/ | Fichiers .slint de l'interface | Carte et navigateur |
| model/ | Logique d'application partagée et trait `Board`, compilés avec l'interface | Carte et navigateur |
| src/ (racine) | Firmware : esp-hal, drivers, radio, branchement de Slint | Carte |
| board-web/ | Équivalents navigateur, compilés en WebAssembly | Navigateur |

Le code d'application n'appelle jamais esp-hal directement. Il passe par l'interface « carte » définie dans model/. Le modèle communautaire slint-esp-workshop sert de point de départ pour ce découpage. Il utilise esp-hal 1.0.0-beta.1, et les versions sont à aligner sur la série 1.3.

## 4. Constats tirés du schéma électrique

Le schéma lu est le fichier hardware/schematic/ESP32-S3-Touch-AMOLED-1.75C-schematic.pdf du dépôt Waveshare.

| Question | Constat | Conséquence pour le plan |
| --- | --- | --- |
| Qui alimente l'écran ? | Le connecteur de la dalle est alimenté par le rail VCC3V3, qui sort du DCDC1 de l'AXP2101. Ce rail alimente aussi l'ESP32. | L'écran est sous tension dès que la puce démarre. Le driver AXP2101 n'est pas un prérequis de l'écran. |
| Qui alimente l'audio ? | Le rail analogique A3V3 des puces audio sort de l'ALDO1 de l'AXP2101. | Le driver AXP2101 passe avant l'audio, pour vérifier ou activer ce rail. |
| Bouton PWR | Il est relié à l'entrée PWRON de l'AXP2101 et, par un transistor, au GPIO 3 de l'ESP32 (signal SYS_OUT). | L'appui se lit sur le GPIO 3 : le niveau est haut à l'appui et bas au relâchement. |
| Bouton BOOT | Il est relié au GPIO 0. | Il se lit comme une entrée simple. |
| Horloge RTC | Le schéma ne contient aucune puce RTC. L'AXP2101 fournit seulement un rail VCC-RTC et une entrée de sauvegarde. | L'heure vient de l'horloge interne de l'ESP32, remise à l'heure par le Wi-Fi. |
| Interruption de l'AXP2101 | Le signal AXP_IRQ ne figure pas dans la table des GPIO de l'ESP32. | L'état de la batterie se lit par interrogation I2C périodique. |
| Annulation d'écho | La sortie du codec ES8311 est rebouclée par un filtre vers la voie 3 de l'ES7210. | Le matériel fournit le signal de référence. Le calcul de l'annulation reste logiciel. |
| Synchronisation d'image | Le signal LCD_TE de la dalle arrive sur le GPIO 13. | Une synchronisation contre le déchirement d'image est possible. |
| Mémoire flash | Le symbole du schéma porte la référence XM25QH128D (16 Mo), alors que la documentation annonce 32 Mo. | La taille réelle se lit en phase 1 avec espflash board-info. Les deux tailles suffisent à deux partitions d'application. |

### Brochage relevé

| Fonction | GPIO |
| --- | --- |
| Écran QSPI | CS 12, horloge 38, données 4 à 7, reset 1, TE 13 |
| Tactile | Reset 2, interruption 11 |
| Bus I2C partagé | SCL 14, SDA 15 |
| Audio I2S | MCLK 16, SCLK 9, LRCK 45, données vers le codec 8, données depuis l'ADC 10 |
| Amplificateur NS4150B | Activation sur le GPIO 46 |
| IMU QMI8658 | Interruption sur le GPIO 21, adresse I2C 0x6B |
| ADC audio ES7210 | Adresse I2C 0x40 |
| USB natif | D- 19, D+ 20 |
| Boutons | BOOT sur le GPIO 0, PWR sur le GPIO 3 |
| Pastilles libres au dos | GPIO 17, 18, 39, 40, 41, 42, et UART0 sur 43 et 44 |

## 5. Matériel et briques Rust

| Matériel ou fonction | Brique Rust | Équivalent dans le simulateur |
| --- | --- | --- |
| Écran AMOLED CO5300, 466 x 466 | esp-hal-co5300 adapté à la 1.75C | Zone de dessin ronde |
| Tactile CST9217 | cst92xx (déjà testé sur cette carte) | Souris ou doigt |
| Alimentation AXP2101 et batterie | axp2101-embedded | Curseur de batterie |
| IMU QMI8658 | qmi8658 | Curseurs ou capteurs du téléphone |
| Codec ES8311 et haut-parleur | es8311 et I2S de esp-hal | Audio du navigateur |
| ADC ES7210 et deux micros | es7210 et I2S de esp-hal | Micro de l'ordinateur |
| Annulation d'écho | sonora-aec3, portage en Rust pur de l'algorithme AEC3 de WebRTC, à valider sur la carte | Fournie par le navigateur |
| Wi-Fi 2,4 GHz | esp-radio et embassy-net | Requêtes HTTP et WebSocket |
| Bluetooth 5 LE | esp-radio et trouble | Non simulé en rôle périphérique |
| Mise à jour à distance (OTA) | Module OTA de esp-bootloader-esp-idf (crate officielle), avec un bootloader ESP-IDF compilé pour le retour arrière | Sans objet |
| Boutons BOOT et PWR | Entrées GPIO | Boutons dans la page |
| Flash | esp-storage et un système de fichiers | Stockage du navigateur |
| PSRAM 8 Mo | esp-alloc | Sans objet |
| USB-C | Logs et flash en natif | Sans objet |

Toutes les crates de drivers sont des projets communautaires portés par une seule personne. Aucune n'est soutenue par Espressif ou Waveshare.

## 6. Plan par lots

### Lot A : faisabilité sur la carte

| # | Phase | Contenu | Critère de fin |
| --- | --- | --- | --- |
| 0 | Référence C | Compiler et flasher les exemples 01_AXP2101 et 02_lvgl_demo_v9 avec ESP-IDF. | Les exemples tournent, et les images par seconde du benchmark sont notées. |
| 1 | Chaîne Rust | Installer espup, esp-generate et espflash. Le firmware Rust a démarré sur COM3 et a détecté 8 Mio de PSRAM. espflash a relevé 32 Mio de flash. Les Findings documentent le correctif de démarrage. | Un log s'affiche, les 8 Mo de PSRAM sont détectés et la taille de la flash est relevée. |
| 2 | Écran | Adapter esp-hal-co5300 : reset sur le GPIO 1, décalage de colonne, séquence d'initialisation recopiée du BSP C. | Un aplat de couleur et un texte s'affichent sans décalage. |
| 3 | Slint sur la carte | Brancher le rendu logiciel de Slint sur un tampon en PSRAM, envoyé à l'écran par le driver. | Une animation simple tourne et sa fluidité est mesurée. |

### Lot B : interaction et simulateur

| # | Phase | Contenu | Critère de fin |
| --- | --- | --- | --- |
| 4 | Alimentation | Initialiser le bus I2C et l'AXP2101. Lire la batterie et vérifier le rail ALDO1. | Le niveau de batterie lu correspond à celui de l'exemple C. |
| 5 | Tactile | Relier cst92xx aux événements de pointeur de Slint. | Un bouton Slint réagit au doigt. |
| 6 | Boutons | Lire BOOT (GPIO 0) et PWR (GPIO 3). | Chaque appui déclenche un événement dans l'interface. |
| 7 | Simulateur web | À la fin du POC, avant la phase 18, découper le dépôt et ajouter la cible WebAssembly avec un affichage rond de 466 pixels. Évaluer en début de phase l'émulateur esp32sim, qui fait tourner le firmware de la carte sans le modifier. | La même page fonctionne dans le navigateur à la souris et sur la carte au doigt. L'essai d'esp32sim a une conclusion écrite dans les Findings. |

La phase 7 compare deux approches, qui ne testent pas la même chose :

| Approche | Ce qui tourne | Ce qu'elle vérifie | Ce qu'elle ne vérifie pas |
| --- | --- | --- | --- |
| Cible WebAssembly de Slint (prévue) | Le code de ui/ et model/, recompilé pour le navigateur, avec les équivalents de board-web/ | L'interface et la logique d'application, avec les capteurs du navigateur | Les drivers, le firmware réel, la vitesse et la mémoire de la carte |
| Émulation par esp32sim | Le binaire du firmware tel qu'il est flashé, sur une ESP32-S3 émulée au niveau des instructions | Le démarrage, les drivers, le Wi-Fi et l'OTA, l'affichage et le tactile, sans la carte | Le timing du cache, la radio au niveau physique, l'audio réel, la consommation |

esp32sim (dépôt mikroverk/esp32sim, licence MIT, écrit en Rust) exécute la vraie ROM, le vrai chargeur de démarrage et l'application. Son modèle de carte `waveshare-amoled175` couvre la dalle CO5300 de 466 x 466 pixels, le tactile CST9217 à l'adresse 0x5A, le QMI8658, l'AXP2101, l'ES8311 et l'ES7210. Le Wi-Fi passe par le blob binaire d'Espressif et ressort sur le réseau du PC par un NAT, en version native seulement. L'option `--tft-png` capture l'écran, `--imu-motion 1` simule les mouvements de l'IMU, et un script rejoue des touchers et des appuis à des instants précis. Un build WebAssembly fait tourner le même émulateur dans un navigateur, sans réseau.

L'essai commence par trois vérifications, dans cet ordre :

1. Le modèle vise la version 1.75 et non la 1.75C. Sur la 1.75, le signal SYS_OUT du bouton PWR et l'interruption de l'AXP2101 passent par un expandeur d'E/S, alors que sur la 1.75C SYS_OUT arrive sur le GPIO 3 et AXP_IRQ n'est pas câblé. Les écarts de câblage entre les deux cartes sont relevés avant l'essai, et un modèle `waveshare-amoled175c` est dérivé si nécessaire, par le trait `BoardModel` de l'émulateur.
2. La documentation d'esp32sim ne montre que des firmwares ESP-IDF. Le démarrage d'un firmware esp-hal, avec esp-rtos, Embassy et 8 Mio de PSRAM, est à constater sur une phase déjà validée sur la carte.
3. Les binaires précompilés existent pour macOS et Linux. Sous Windows, l'émulateur tourne dans WSL2, déjà prévu en repli.

Si l'essai réussit, esp32sim sert à trois usages. Il raccourcit les itérations sur l'interface sans flasher, il permet de tester le Wi-Fi et l'OTA sur le PC, et son build WebAssembly fournit une démo du firmware réel dans un navigateur, à côté de la cible Slint. Il peut aussi comparer des captures d'écran de référence en intégration continue. Si l'essai échoue, la phase 7 se limite à la cible WebAssembly de Slint. L'essai a montré que esp32sim demande un build sans Bluetooth et un modèle de carte dérivé pour la 1.75C, et qu'il complète la page web sans la remplacer.

Deux autres outils ont été écartés. Wokwi émule l'ESP32-S3 et accepte Rust, mais il n'a aucun modèle de cette carte, ni de la dalle AMOLED en QSPI ni des puces d'alimentation et d'audio. Son moteur est propriétaire, et l'extension VS Code demande une licence payante après l'essai. Le QEMU d'Espressif est open source, mais il n'émule ni le Wi-Fi ni les périphériques de la carte, et son écran est un panneau RGB virtuel absent du matériel réel.

### Lot C : capteurs et audio

| # | Phase | Contenu | Critère de fin |
| --- | --- | --- | --- |
| 8 | IMU | Ajouter qmi8658 sur la carte, puis des curseurs lors de la phase simulateur. | L'inclinaison déplace un élément à l'écran sur les deux cibles. |
| 9 | Sortie audio | Configurer l'ES8311, l'I2S et l'amplificateur. | Un son est joué avec réglage du volume. |
| 10 | Entrée audio | Configurer l'ES7210 et les deux micros. | Un enregistrement est relu sur le haut-parleur. |

La phase 10 se termine par un essai d'annulation d'écho avec Sonora (dépôt dignifiedquire/sonora, crate sonora-aec3, licence BSD-3). Sonora est un portage en Rust pur du traitement audio de WebRTC, et la suite de tests C++ d'origine (plus de 2 400 tests) passe sur la version Rust. L'essai se fait en deux temps. La crate est d'abord compilée pour l'ESP32-S3 en no_std, avec ou sans retouche. Le temps de traitement d'une trame de 10 ms à 16 kHz est ensuite mesuré sur la carte, et il doit rester nettement sous 10 ms. Le signal de référence vient de la voie 3 de l'ES7210. Si l'un des deux temps échoue, le repli est un filtre adaptatif simple de type NLMS écrit en Rust, plus léger et de qualité moindre. La bibliothèque ESP-SR d'Espressif n'est pas retenue, parce qu'elle est livrée en binaire sans source.

### Lot D : radio et mise à jour à distance

| # | Phase | Contenu | Critère de fin |
| --- | --- | --- | --- |
| 11 | Wi-Fi | Connecter la carte à un réseau avec esp-radio et embassy-net. | Une heure récupérée en HTTPS s'affiche à l'écran. |
| 12 | OTA côté carte | Créer deux partitions d'application. Lire la version publiée sur les Releases GitHub, télécharger le binaire en HTTPS, le vérifier par son empreinte SHA-256, l'écrire dans la seconde partition et redémarrer dessus. Le nouveau firmware se déclare valide après un autotest. | Une version est poussée par Wi-Fi, et une version cassée volontairement provoque le retour à la précédente. |
| 13 | Bluetooth LE | Annoncer la carte et exposer une caractéristique avec trouble. | Un téléphone lit et écrit une valeur. |
| 14 | Coexistence | Faire tourner Wi-Fi, Bluetooth, écran et audio ensemble. | Les liaisons tiennent dix minutes sans coupure. |

À partir de la phase 12, le déploiement par Wi-Fi s'ajoute au câble. Le flash USB reste l'outil du développement des drivers, parce qu'il prend quelques secondes et donne les logs. Le bouton BOOT et l'USB permettent de récupérer la carte dans tous les cas.

### Lot E : système

| # | Phase | Contenu | Critère de fin |
| --- | --- | --- | --- |
| 15 | Flash | Mettre en place un système de fichiers pour les réglages et les données. | Un réglage survit au redémarrage et à une mise à jour à distance. |
| 16 | Batterie et veille | Lire la charge, entrer en veille, se réveiller au toucher ou au bouton. | La carte s'endort, puis se réveille au toucher, par BOOT et par PWR. |
| 17 | USB (abandonnée) | Le mode périphérique USB n'est pas testé. La carte est déjà vue comme un port série par son contrôleur intégré, qui sert au flash et aux logs, et le mode périphérique couperait ce port pendant son utilisation. | Sans objet. |

### Lot F : clôture

| # | Phase | Contenu | Critère de fin |
| --- | --- | --- | --- |
| 18 | Démo et bilan | Écrire une démo qui utilise chaque composant, puis comparer C et Rust. | La démo tourne sur la carte, sa partie logicielle tourne dans le simulateur, et un tableau compare la fluidité, la mémoire, la consommation et la taille du firmware. |

### Hors POC : service de versions

Un service qui stocke les versions, connaît les cartes et expose le déploiement à un agent de code par MCP constitue un second projet. Le projet open source EspHub (esphub.ai) couvre ce besoin pour les cartes ESP32. La première étape, après le POC, consiste à vérifier s'il accepte un firmware Rust esp-hal. Un service maison en Rust ne se justifie que dans le cas contraire.

## 7. Jalons de décision

| Jalon | Question | Si la réponse est non |
| --- | --- | --- |
| Fin de la phase 2 | L'écran affiche-t-il correctement ? | Repli sur la crate sunsided/co5300, ou portage direct du composant C esp_lcd_co5300. |
| Fin de la phase 3 | Slint atteint-il 20 images par seconde sur une animation simple ? | Rafraîchissement partiel et hausse de la fréquence du bus, puis remise en cause de Slint. |
| Fin de la phase 14 | La mémoire interne suffit-elle à la radio, à l'affichage et à l'audio réunis ? | Réduction des tampons ou déplacement en PSRAM. |

## 8. Écarts connus par rapport au C

| Sujet | Écart |
| --- | --- |
| Parité visuelle | Les démos LVGL de Waveshare ne sont pas reproduites. La comparaison porte sur le matériel et la fluidité. |
| Débit d'affichage | esp-hal limite un transfert SPI à 32 736 octets. Le driver mesure 25 ms pour un écran complet de 480 x 480, soit environ 40 images par seconde au plafond. |
| Audio | La couche esp_codec_dev n'existe pas en Rust. Le volume et les horloges sont à écrire. |
| Annulation d'écho | Le C s'appuie sur ESP-SR, une bibliothèque d'Espressif livrée en binaire sans source. En Rust, le candidat est Sonora, un portage de l'algorithme AEC3 de WebRTC qui vise les ordinateurs et les téléphones. Son fonctionnement sur microcontrôleur n'est pas établi. |
| Radio | esp-radio s'appuie sur les mêmes blocs binaires fermés d'Espressif que le C. |
| Mise à jour à distance | Un firmware esp-hal reprend le chargeur de démarrage, la table de partitions et le format OTA d'ESP-IDF. La logique de téléchargement, fournie par esp_https_ota en C, est à assembler en Rust. |
| USB | Le second contrôleur USB de l'ESP32-S3, qui permettrait à la carte de se présenter comme un clavier ou une carte son, n'est pas testé en Rust. `esp-hal` en fournit le pilote de base. |
| Bluetooth dans le simulateur | Un navigateur ne joue que le rôle central. Le rôle périphérique se teste sur la carte. |
| Réseau dans le simulateur | Un navigateur n'ouvre pas de connexion TCP brute. Le code réseau partagé reste au niveau HTTP ou WebSocket. |
| Simulateur | La cible WebAssembly de Slint ne reflète ni la vitesse ni les limites de mémoire de la carte, et elle ne teste pas les drivers. L'émulateur esp32sim teste les drivers et le firmware réel, mais il ne modélise ni le timing du cache ni la radio au niveau physique. |

## 9. Questions techniques à examiner

- Vérifier la compatibilité des versions retenues d'esp-radio et de trouble avec ESP32-S3 et esp-hal.
- Comparer les pilotes communautaires aux pilotes C de référence avant leur adoption. Mesurer la compatibilité no_std, le temps de calcul et la consommation de mémoire de sonora-aec3 sur l'ESP32-S3.
- Vérifier la possibilité de remplacer un firmware C par un firmware Rust par OTA, et inversement.
- Vérifier en phase 7 qu'un firmware esp-hal démarre dans esp32sim, et relever les écarts de câblage entre les modèles 1.75 et 1.75C.

## 10. Sources

- [Dépôt Waveshare de la carte (exemples et schéma)](https://github.com/waveshareteam/ESP32-S3-Touch-AMOLED-1.75C)
- [Documentation Waveshare de la carte](https://docs.waveshare.com/ESP32-S3-Touch-AMOLED-1.75C)
- [BSP C de la carte](https://github.com/waveshareteam/Waveshare-ESP32-components/tree/master/bsp/esp32_s3_touch_amoled_1_75c)
- [esp-hal-co5300](https://github.com/tssujt/esp-hal-co5300)
- [sunsided/co5300](https://github.com/sunsided/co5300)
- [cst92xx-touch-driver](https://github.com/ScripTerasu/cst92xx-touch-driver)
- [qmi8658](https://github.com/IniterWorker/qmi8658)
- [axp2101-embedded](https://github.com/trevorflahardy/axp2101-embedded)
- [es8311](https://github.com/QuackHack-McBlindy/es8311) et [es7210](https://github.com/QuackHack-McBlindy/es7210)
- [trouble](https://github.com/embassy-rs/trouble)
- [esp-hal-ota](https://lib.rs/crates/esp-hal-ota)
- [Module OTA de esp-bootloader-esp-idf](https://docs.espressif.com/projects/rust/esp-bootloader-esp-idf/0.4.0/esp32h2/esp_bootloader_esp_idf/ota/index.html)
- [The Rust on ESP Book, chapitre OTA](https://docs.espressif.com/projects/rust/book/application-development/ota.html)
- [EspHub](https://esphub.ai/)
- [Licence de Slint](https://github.com/slint-ui/slint/blob/master/LICENSE.md)
- [Modèle slint-esp-workshop](https://github.com/WilstonOreo/slint-esp-workshop)
- [esp32sim](https://github.com/mikroverk/esp32sim) et [sa documentation des cartes](https://github.com/mikroverk/esp32sim/blob/main/docs/boards.md)
- [Wokwi, simulation ESP32](https://docs.wokwi.com/guides/esp32) et [ses plans](https://wokwi.com/pricing)
- [QEMU d'Espressif pour l'ESP32-S3](https://github.com/espressif/esp-toolchain-docs/blob/main/qemu/esp32s3/README.md)
