# Référence C de la veille profonde

Ce programme ESP-IDF 6.1 met la carte dans l'état où le firmware Rust la laisse juste avant sa veille profonde, puis il s'endort. On compare ensuite les deux courants avec un multimètre. Il n'utilise ni Wi-Fi, ni Bluetooth, ni PSRAM.

## Compiler

```sh
cd <dossier-du-depot>/reference-c/veille
./build.sh
```

Le script compile dans un conteneur (podman, sinon docker) avec la même image figée que `bootloader/build.sh`, puis il écrit `build/veille.bin`. Il n'appelle jamais espflash.

## Écrire dans la carte

Il faut écrire `veille.bin` seul à l'adresse `0x20000`, sans effacer toute la puce, pour garder le bootloader, la table de partitions, `nvs` et `storage` :

```sh
espflash write-bin --chip esp32s3 0x20000 build/veille.bin
```

Le programme se lance ensuite au prochain démarrage. Il journalise chaque étape sur la liaison USB série, attend 10 s après le démarrage, puis entre en veille profonde. Il se réveille au toucher, par BOOT ou par PWR, et refait alors la même séquence.

## Revenir au firmware Rust

Il suffit de réécrire l'image Rust à la même adresse, avec la commande habituelle du dépôt (`cargo +esp run --release`, dont le lanceur écrit dans `ota_0` et efface `otadata`). Rien d'autre n'a changé dans la carte.

## Mode de veille par défaut

| Plateforme | Mode par défaut | Ce que cela change ici |
| --- | --- | --- |
| ESP-IDF (ce programme) | Aucun : la veille ne se lance que sur appel de `esp_deep_sleep_start`. Les domaines RTC sont en automatique, et le domaine des périphériques RTC reste allumé parce que `ext0` est armé. | Le programme le force aussi à allumer pour garder le tirage interne de GPIO 11. |
| esp-hal (firmware Rust) | `RtcSleepConfig::deep()` : les périphériques RTC sont éteints en veille profonde, et les broches de réveil passent par les chemins basse consommation (`ext0` ou `ext1`) de la bibliothèque. | Le domaine des périphériques RTC est éteint côté Rust, allumé côté C : cette différence peut changer le courant de quelques microampères. |

## Différences connues avec l'état du firmware Rust

- Le firmware initialise la PSRAM et le panneau complet avant de les endormir. Ce programme n'initialise pas la PSRAM, et il n'envoie au panneau que `0x11`, `0x28` et `0x10` après une impulsion de reset. L'état de la PSRAM et de la flash pendant la veille peut donc différer, et l'état interne du panneau aussi.
- Le domaine des périphériques RTC reste allumé dans ce programme, pour garder le tirage interne de GPIO 11 actif, alors que `RtcSleepConfig::deep()` l'éteint. Le courant de veille du C peut donc dépasser celui du Rust pour cette seule raison.
- GPIO 46 est mis au niveau bas sans verrou : la résistance externe R31 (10 kΩ vers la masse) garde l'amplificateur éteint, comme dans le firmware.
