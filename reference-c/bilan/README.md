# Programme de mesure C (phase 18)

Ce programme ESP-IDF 6.1 (LVGL 9.5, bibliothèque Waveshare 3.0.0) affiche les deux scènes du programme Rust `src/bin/bilan.rs` et imprime les mêmes lignes `BILAN` sur la liaison USB série. Les deux programmes servent à comparer la fluidité et la mémoire de C et de Rust sur la même carte. Les deux programmes ont été mesurés sur la carte. En `partial`, seule la passe sans radios est valable : ensuite, `esp_wifi_init` échoue avec `ESP_ERR_NO_MEM`, puis un transfert échoue avec la même erreur (plus grand bloc DMA libre : 9 728 octets).

## Quatre images

Chaque image correspond à un réglage de l'écran et à une variante des radios.

| Réglage | Ce qu'il fait |
| --- | --- |
| `full` | Conditions identiques à celles du programme Rust : un seul cœur, une seule unité de dessin LVGL, code en flash compilé pour la taille, un seul tampon de 466 x 466 en `RGB565_SWAPPED` dans la PSRAM. L'écran entier part à la fin de chaque image, et la fin de l'image est celle du transfert DMA. |
| `partial` | La configuration du paquet de la carte, appelée par `bsp_display_start` sans modification : deux unités de dessin, deux tampons de 50 lignes en PSRAM, code et données en lecture seule exécutés depuis la PSRAM, seules les zones modifiées partent. Seule la période du minuteur de rafraîchissement de LVGL change, elle passe à 1 ms. |

| Variante | Ce qu'elle fait |
| --- | --- |
| `screen` | Mesure l'écran seul (`radios=0`). |
| `radios` | Mesure l'écran seul, puis démarre le BLE et le Wi-Fi et recommence (`radios=1`). La seconde passe ne se termine pas en `partial`, voir plus haut. |

## Compiler

```sh
cd <dossier-du-depot>/reference-c/bilan
./build.sh <full|partial> <screen|radios>
```

Le script compile dans un conteneur (podman, sinon docker) avec la même image figée que `bootloader/build.sh`. Il écrit `build/bilan-<réglage>-<variante>.bin`, puis le `.elf`, le `.map` et le `sdkconfig` utilisés, et il affiche la taille et l'empreinte SHA-256 de l'image. Il n'appelle jamais espflash. Un volume `bilan-ccache` garde le cache de compilation, car la première compilation de LVGL dure plusieurs minutes. La machine podman n'a que deux cœurs, donc le script limite la compilation à deux tâches.

Les versions des dépendances sont figées par `dependencies.lock`, et le composant de gestion de l'IDF les télécharge pendant la compilation. Aucun composant n'est copié dans le dépôt.

## Écrire dans la carte

Il faut écrire l'image seule à l'adresse `0x20000`, sans effacer toute la puce, pour garder le bootloader, la table de partitions, `nvs` et `storage`. La première commande efface le choix de l'emplacement de démarrage. Sans elle, une carte mise à jour par le réseau pourrait démarrer sur l'autre emplacement, et la mesure porterait sur le firmware Rust.

```sh
espflash erase-parts --chip esp32s3 --partition-table ../../partitions.csv otadata
espflash write-bin --chip esp32s3 0x20000 build/bilan-full-screen.bin
```

Les lignes sortent au fil de la mesure, donc il faut ouvrir le moniteur série avant le démarrage. Une passe dure environ 32 s : deux scènes, avec pour chacune une seconde de stabilisation et trois fenêtres de cinq secondes. Après la dernière ligne, la carte garde la dernière image affichée. Les lignes attendues sont celles du programme Rust, avec `lang=c` :

```
BILAN fps lang=c config=<full|partial> scene=<disk|grid> radios=<0|1> fps=<x.xx> render_us=<n> transfer_us=<n>
BILAN mem lang=c config=<full|partial> radios=<0|1> int_used=<n> int_free=<n> int_min_free=<n> psram_used=<n>
BILAN radio ble=<ok|error> wifi=<ok|error> networks=<n>
BILAN done
```

Une radio qui ne démarre pas imprime sa cause sur une ligne `BILAN error ble ...` ou `BILAN error wifi ...`, puis le programme continue. Le tableau des Findings ne doit pas présenter ces valeurs comme « radios démarrées » quand la ligne `BILAN radio` contient `error`. Après le démarrage des radios, une ligne `BILAN info dma_largest=<n>` donne le plus grand bloc libre de mémoire interne compatible DMA. Une erreur de transfert, détectée dans les deux réglages par une redirection de `esp_lcd_panel_draw_bitmap`, imprime `BILAN error transfer ...` et arrête la mesure sans ligne `BILAN done`.

## Revenir au firmware Rust

Il suffit de réécrire l'image Rust à la même adresse, avec la commande habituelle du dépôt (`cargo +esp run --release`, dont le lanceur écrit dans `ota_0` et efface `otadata`). Cette commande réécrit aussi le bootloader et la table de partitions du dépôt, sans toucher à `nvs` ni à `storage`.

## Ce que le programme ne touche pas

La partition `nvs` de cette carte contient le réseau enregistré par l'utilisateur, dans un format qu'ESP-IDF ne comprend pas, et le code d'ESP-IDF l'effacerait. Le programme ne l'ouvre donc jamais :

- aucun fichier de `main/` n'appelle une fonction `nvs_`, `esp_partition_` ou `esp_flash_` ;
- `CONFIG_ESP_WIFI_NVS_ENABLED`, `CONFIG_ESP_PHY_CALIBRATION_AND_DATA_STORAGE`, `CONFIG_ESP_PHY_INIT_DATA_IN_PARTITION` et `CONFIG_BT_NIMBLE_NVS_PERSIST` sont désactivés, et le Wi-Fi démarre avec `nvs_enable = 0` et `WIFI_STORAGE_RAM` ;
- le fichier `.map` de chaque image montre que `nvs_flash_init`, `nvs_flash_erase`, `esp_partition_write`, `esp_partition_erase_range`, `esp_flash_write`, `esp_flash_erase_region` et `esp_ota_write` ne font pas partie de l'image finale. Dans les images `radios`, `nvs_open` et `nvs_set_*` y restent, parce que la table de fonctions du pilote Wi-Fi et le code du PHY les référencent. Sans `nvs_flash_init`, ces fonctions échouent avant tout accès à la flash, et aucune fonction capable d'écrire ou d'effacer une partition n'existe dans l'image pour les relayer.

## Écarts connus avec le programme Rust

Les écarts suivants n'ont pas pu être évités. Ils portent sur les scènes, sur la mesure et sur les radios.

**Scènes.** Les couleurs, les tailles et les formules sont celles du tableau du plan. LVGL place les objets sur des pixels entiers, alors que Slint peut placer un bord entre deux pixels. Les bords arrondis sont lissés par chaque moteur à sa façon.

**Boucle de mesure.** La boucle principale déplace la scène, puis dort un tick (1 ms) avant de relire les compteurs. En `partial`, une invalidation réveille tout de suite la tâche de l'adaptateur Waveshare (son délai minimal `task_min_delay_ms` ne joue que lorsqu'elle n'a rien à faire). En `full`, la tâche LVGL dort 1 tick (1 ms) entre deux passes, donc seul `full` paie une attente de 0 à 1 ms par image (environ 1 ms mesuré). Le programme Rust cède la main pour 1 µs seulement après chaque image. Cette attente pèse davantage sur les scènes rapides. De plus, les positions entières ne produisent aucune image C quand rien n'a bougé : sur le disque, cela plafonne C à environ 450 images par seconde (un calcul, proche des 444 mesurées).

**Comptage des images.** Une image compte quand son dernier transfert est terminé. Le programme redirige pour cela l'appel à `lv_display_flush_ready` (option de l'éditeur de liens `--wrap`), que l'adaptateur Waveshare fait depuis l'interruption du bus SPI à la fin du dernier envoi. Le décompte est donc exact, alors que le programme Rust compte dans sa boucle. La boucle C lit les compteurs toutes les millisecondes, donc la durée d'une fenêtre est connue à 1 ms près.

**Temps de calcul et d'envoi.** En `full`, `render_us` va du début du rafraîchissement au début du dernier envoi, et `transfer_us` va du début du dernier envoi à la fin du transfert DMA. En `partial`, le calcul et l'envoi se recouvrent : `render_us` vaut le temps total de l'image moins l'attente finale, et `transfer_us` vaut 0.

**Mémoire.** `int_used` et `psram_used` viennent de `heap_caps_get_info` et ne comptent que le tas (octets alloués), sans données statiques, comme dans le programme Rust. Les piles des tâches créées sont comptées, mais pas la pile principale de Rust. Le tas interne de C est toute la mémoire interne libre (plusieurs centaines de Kio), alors que celui du programme Rust est limité à 100 Kio. Il faut donc comparer `int_used` et l'écart entre `int_free` et `int_min_free`, pas `int_free` seul. `int_min_free` est le minimum de la mémoire interne libre, relevée après chaque passe de la boucle qui a terminé une image, remis à zéro au début de chaque série de mesures. Les deux tampons de 4 Kio du programme Rust sont statiques et hors de son `int_used`. En `full`, la file du pilote SPI est réduite à 2 transactions (`CONFIG_BSP_LCD_TRANS_QUEUE_DEPTH=2`) pour s'en approcher. Le pilote arrondit la limite de 4096 octets à deux descripteurs, donc chaque morceau fait 8184 octets. Il garde alloués les tampons des deux dernières transactions jusqu'à la commande suivante : ce résidu d'environ 8,7 Ko compte dans `int_used`, et jusqu'à 16 Ko sont alloués pendant l'envoi. `partial` garde la file du paquet de la carte (10 transactions) et son résidu. `psram_used` contient les tampons d'image de C : 434 312 octets en `full`, et deux tampons de 50 lignes en `partial`. LVGL place dans la PSRAM toute allocation de plus de 16 Kio (`SPIRAM_MALLOC_ALWAYSINTERNAL`).

**Transfert de la PSRAM vers l'écran.** Le paquet Waveshare crée le bus sans l'option `psram_dma_direct` d'ESP-IDF. Le pilote SPI ne donne donc jamais le tampon de la PSRAM au DMA : il copie chaque morceau dans un tampon interne compatible DMA, puis le DMA envoie ce tampon. Le programme Rust fait de même avec deux tampons internes de 4 Kio remplis par le processeur. En `full`, le bus découpe l'envoi en morceaux de 8184 octets, avec deux transactions en file. En `partial`, l'adaptateur envoie chaque zone, et le pilote la découpe en morceaux de 32 Kio au plus (une bande de 50 lignes fait 46 Kio).

**Une unité de dessin, un cœur.** En `full`, `CONFIG_FREERTOS_UNICORE` met tout sur un seul cœur, comme le programme Rust qui n'utilise que le cœur principal. En `partial`, les deux cœurs servent, et la tâche de l'adaptateur n'a pas d'affinité.

**Tactile.** En `partial`, `bsp_display_start` initialise aussi le contrôleur tactile et son minuteur de lecture LVGL, ce que ni `full` ni le programme Rust ne font. L'écran n'est pas touché pendant la mesure.

**Radios.** Les réglages sont ceux du programme Rust autant que les bibliothèques le permettent : BLE d'abord, annonce connectable et détectable toutes les 200 ms sous le nom `bilan`, sans service GATT, puis Wi-Fi en station, sommeil minimal du modem, un seul balayage, aucune connexion, aucune pile TCP/IP. Les écarts qui restent :

- L'hôte BLE est NimBLE (une connexion, rôle périphérique seulement), alors que le programme Rust utilise `trouble-host`. Les tailles des tampons, les tâches et l'adresse (NimBLE choisit l'adresse publique de la puce par `ble_hs_id_infer_auto`) diffèrent donc.
- Le code du contrôleur BLE s'exécute depuis la flash (`CONFIG_BT_CTRL_RUN_IN_FLASH_ONLY`) dans les deux réglages. Avec les fonctions de LVGL en IRAM (réglage `partial`), le contrôleur en IRAM ferait dépasser la portée du vecteur d'exception de débogage, et l'édition de liens échouerait. Le programme n'écrit jamais dans la flash, donc le contrôleur ne perd jamais son code.
- Le sommeil du modem BLE vient de `CONFIG_BT_CTRL_MODEM_SLEEP`, avec le quartz principal comme horloge basse consommation. Cela correspond à `with_modem_sleep(true)` du côté Rust, sans que l'équivalence exacte soit établie.
- Le Wi-Fi utilise la configuration par défaut d'ESP-IDF (`WIFI_INIT_CONFIG_DEFAULT`), qui réserve ses propres tampons. Le balayage est lancé sans attente bloquante, avec des durées de balayage actif de 10 ms au minimum et 20 ms au maximum comme `esp-radio`, et borné à 10 s par une attente de `WIFI_EVENT_SCAN_DONE`. Les autres valeurs par défaut de `esp-radio` peuvent différer. Le nombre de réseaux vient de `esp_wifi_scan_get_ap_num`, et la liste est ensuite libérée.
- Le pilote Wi-Fi poste ses événements dans la boucle d'événements par défaut d'ESP-IDF, que le programme crée (une tâche de plus, sans pile réseau). Le programme Rust n'en a pas.
- Le PHY fait une calibration complète à chaque démarrage, puisque les données ne sont pas enregistrées. La coexistence Wi-Fi et BLE est celle du logiciel d'ESP-IDF.
- Les tâches des radios tournent sur le cœur 0 en `partial`, et sur l'unique cœur en `full`.
