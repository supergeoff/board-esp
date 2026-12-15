# Phase 4 : télémétrie AXP2101 en Rust

## But

Sur la Waveshare ESP32-S3 Touch AMOLED 1.75C, le firmware affiche l’état de la batterie et d’ALDO1 sur le port série, tout en conservant l’animation Slint de la phase 3. Le niveau de batterie doit concorder avec l’exemple fournisseur `01_AXP2101` dans les mêmes conditions de mesure.

## Approches

- **Accès direct en lecture, retenu.** `esp-hal 1.3.0` suffit pour lire les quelques registres requis et laisse intacts les réglages du PMIC.
- **Pilote Rust externe.** `axp2101-embedded 0.3.0` couvre ces lectures, mais ajoute une dépendance. Sa méthode `init()` modifierait aussi la mesure TS/NTC.
- **Portage de l’initialisation fournisseur.** L’exemple modifie des rails et des paramètres de charge qui ne sont pas nécessaires à la télémétrie. Son écran reste éteint, ce qui ne convient pas à la démonstration Slint.

## Design

Le firmware instancie un seul I²C à 100 kHz, avec SDA sur GPIO15 et SCL sur GPIO14. Le module `src/axp2101.rs` ne possède pas le bus : chaque lecture emprunte le transport le temps d’une transaction combinée à l’adresse `0x34`. Le firmware ne change ni les dépendances et leur verrou ni le chemin Slint, PSRAM, SPI2/QSPI à 40 MHz et CO5300. Le tactile, les IRQ, le réglage du chargeur et la mise hors tension restent hors périmètre.

Le firmware vérifie `0x03 == 0x4A` avant de lire les autres registres. Il relève la présence de la batterie via `0x00[3]` et ne lit le pourcentage `0xA4` que si elle est détectée. `0 %` est une mesure valide, une valeur supérieure à `100` est invalide et une erreur I²C reste distincte de l’absence. Il affiche l’étape de charge (`0x01[2:0]`), l’état d’ALDO1 (`0x90[0]`) et sa consigne (`0x92[4:0]`), sans présenter cette consigne comme une tension mesurée. Une erreur de configuration ou de lecture du PMIC n’arrête pas l’affichage ; les transactions ont une durée bornée et les interrogations périodiques restent hors du transfert d’une image. La phase ne comporte aucune écriture de configuration dans l’AXP2101. Si ALDO1 est éteint, le firmware le signale et le laisse en l’état ; une activation reste un changement distinct, après vérification de sa charge sur la carte.

## Vérification

Un faux bus vérifie les transactions exactes, les entrées limites et les erreurs. La compilation Rust verrouillée cible l’ESP32-S3. Après accord explicite pour tout flash, vérifier sur COM3 le démarrage sur USB sans batterie, le niveau avec une cellule compatible, l’état du chargeur et d’ALDO1, puis comparer la jauge à `01_AXP2101` avec la même batterie et le même état VBUS. Vérifier l’animation à l’œil et trois fenêtres consécutives d’au moins 20 transferts d’image par seconde. Le document Master ne change pas.

## Références

- Exemple `01_AXP2101` du dépôt `waveshareteam/ESP32-S3-Touch-AMOLED-1.75C`, commit `c2f5ee1bc721417e126f26630eef7ad45d19d56c`, fichiers `main/axp2101_registers.h` et `main/port_axp2101.cpp`.
- [Fiche X-Powers AXP2101 V1.0](https://files.waveshare.com/wiki/common/X-power-AXP2101_SWcharge_V1.0.pdf).
- [API I²C esp-hal 1.3.0, ESP32-S3](https://docs.espressif.com/projects/rust/esp-hal/1.3.0/esp32s3/esp_hal/i2c/master/struct.I2c.html).
