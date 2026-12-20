# Bootloader ESP-IDF de board-esp

Le dossier contient le second étage de démarrage, `bootloader.bin`, compilé depuis ESP-IDF avec le retour arrière activé. Le module OTA de `esp-bootloader-esp-idf` ne peut annuler une mise à jour après un plantage qu'avec ce bootloader. Les bootloaders fournis par espflash ne contiennent pas cette option.

## Version d'ESP-IDF

| Élément | Valeur |
|---|---|
| Bootloader ESP32-S3 d'espflash 4.7.0 | ESP-IDF `v6.1-829-g9a97f6c54ec` |
| Image Docker retenue | `docker.io/espressif/idf:v6.1` |

Le plan supposait une version 5.x. Le bootloader d'espflash 4.7.0 porte en réalité la chaîne `v6.1-829-g9a97f6c54ec`, qui désigne un commit situé 829 commits après l'étiquette `v6.1`. Aucune image `espressif/idf` ne porte ce commit exact. Le tag `v6.1`, publié le 2026-08-26, est donc la version de publication la plus proche. Le bootloader obtenu peut donc différer de celui d'espflash par ces 829 commits. La présence de l'option de retour arrière se prouve par le `sdkconfig` de notre compilation, et non par une chaîne du binaire d'espflash, qui n'en contient aucune.

### Comment cette version a été trouvée

La chaîne se lit dans le binaire d'espflash, qui embarque le bootloader :

```sh
ESPF=$(cd .. && mise which espflash)
grep -a -o -E 'v6\.1-[0-9a-z-]+' "$ESPF" | sort | uniq -c
```

Les occurrences `v6.1-829-g9a97f6c54ec` se trouvent juste avant la chaîne `ESP-IDF %s 2nd stage bootloader`, dans les images ESP32-S3 (en-tête `0xE9`, identifiant de puce `0x0009` à l'octet 12).

## Compilation

```sh
bootloader/build.sh
```

Le script utilise `podman` s'il est installé, sinon `docker`. Il crée un projet vide dans un dossier temporaire, copie `sdkconfig.defaults`, lance `idf.py bootloader` dans l'image `espressif/idf:v6.1`, puis copie `build/bootloader/bootloader.bin` dans ce dossier. Le premier lancement télécharge une image volumineuse.

## Options

`sdkconfig.defaults` ne contient que ces trois lignes. Le reste reprend les valeurs par défaut d'ESP-IDF.

| Option | Valeur | Rôle |
|---|---|---|
| `CONFIG_IDF_TARGET` | `"esp32s3"` | Cible du bootloader |
| `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE` | `y` | Retour arrière après un plantage |
| `CONFIG_PARTITION_TABLE_OFFSET` | `0x8000` | Adresse de la table de partitions |

La taille de flash du bootloader reste à la valeur par défaut d'ESP-IDF (2 Mo dans l'en-tête). Espflash réécrit le mode, la taille et la fréquence de flash dans l'en-tête lors du flash, si bien que la valeur du fichier n'a pas d'effet sur la carte.

## Vérification

Résultat de la dernière compilation :

| Contrôle | Résultat |
|---|---|
| `strings bootloader/bootloader.bin \| grep -E "v6\.[0-9]"` | `v6.1` |
| Octets d'en-tête | `e9 03 02 1f …`, identifiant de puce `09 00` (ESP32-S3) |
| Taille | 21 200 octets |
| SHA-256 | `c3727c6162dadad0ab919c5d5f870f297618093aebcb4171441c470815cd86cb` |

Le fichier `sdkconfig` généré par la compilation contient les trois options ci-dessus, dont `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y`.

## Mise à jour

Recompilez le bootloader après toute modification de `sdkconfig.defaults` ou de la version d'ESP-IDF, puis recommittez `bootloader.bin` avec la nouvelle version. La publication ne recompile pas le bootloader.
