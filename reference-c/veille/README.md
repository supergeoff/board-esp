# Référence C de la veille profonde

Ce programme ESP-IDF 6.1 met la carte dans l'état où le firmware Rust la laisse juste avant sa veille profonde, puis il s'endort. Il sert à comparer les deux courants avec un multimètre. Cette mesure n'a pas été faite, et le programme n'a pas encore été lancé sur la carte. Il n'utilise ni Wi-Fi, ni Bluetooth, ni PSRAM.

## Compiler

```sh
cd <dossier-du-depot>/reference-c/veille
./build.sh
```

Le script compile dans un conteneur (podman, sinon docker) avec la même image figée que `bootloader/build.sh`, puis il écrit `build/veille.bin`. Il n'appelle jamais espflash.

## Écrire dans la carte

Il faut écrire `veille.bin` seul à l'adresse `0x20000`, sans effacer toute la puce, pour garder le bootloader, la table de partitions, `nvs` et `storage`. La première commande efface le choix de l'emplacement de démarrage. Sans elle, une carte mise à jour par le réseau pourrait démarrer sur l'autre emplacement, et la mesure porterait sur le firmware Rust.

```sh
espflash erase-parts --chip esp32s3 --partition-table ../../partitions.csv otadata
espflash write-bin --chip esp32s3 0x20000 build/veille.bin
```

Le programme journalise chaque étape sur la liaison USB série, attend 10 s après le démarrage, puis entre en veille profonde. Il se réveille au toucher, par BOOT ou par PWR, et refait alors la même séquence. Avant de mesurer, il faut vérifier que le journal contient les lignes `veille` et aucune erreur.

## Revenir au firmware Rust

Il suffit de réécrire l'image Rust à la même adresse, avec la commande habituelle du dépôt (`cargo +esp run --release`, dont le lanceur écrit dans `ota_0` et efface `otadata`). Rien d'autre n'a changé dans la carte.

La liaison USB disparaît pendant la veille, et le programme se rendort 10 s après chaque démarrage. Il faut donc compiler d'abord, réveiller la carte en touchant l'écran, puis lancer l'écriture dans les 10 s.

## Mode de veille par défaut

| Plateforme | Mode par défaut | Ce que cela change ici |
| --- | --- | --- |
| ESP-IDF (ce programme) | Aucun : la veille ne se lance que sur appel de `esp_deep_sleep_start`. Les domaines RTC sont en automatique, et le domaine des périphériques RTC reste allumé parce que `ext0` est armé. | Le programme le force aussi à allumer pour garder le tirage interne de GPIO 11. |
| esp-hal (firmware Rust) | `RtcSleepConfig::deep()` choisit le mode à très basse consommation de la puce, qu'ESP-IDF n'utilise que sur demande. Le réveil par `ext0` garde aussi les périphériques RTC allumés. | Les broches de réveil et le domaine RTC sont dans le même état que dans le programme C. Le mode de veille diffère, et il peut donner au firmware Rust un courant plus bas. |

## Différences connues avec l'état du firmware Rust

- Chaque programme garde le mode de veille par défaut de sa plateforme. C'est la première cause à examiner si les deux courants diffèrent.
- Le firmware initialise la PSRAM et le panneau complet avant de les endormir. Ce programme n'initialise pas la PSRAM, et il n'envoie au panneau que `0x11`, `0x28` et `0x10` après une impulsion de reset. L'état de la PSRAM et de la flash pendant la veille peut donc différer, et l'état interne du panneau aussi.
- GPIO 46 est mis au niveau bas sans verrou : la résistance externe R31 (10 kΩ vers la masse) garde l'amplificateur éteint, comme dans le firmware.
