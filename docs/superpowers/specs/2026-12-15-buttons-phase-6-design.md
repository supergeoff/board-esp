# Phase 6 : boutons BOOT et PWR sur la Waveshare 1.75C

## Résultat attendu

Le POC part de la phase 5 validée (`924fdae`). Sur l’écran rond, une ligne au-dessus du disque indique par exemple « BOOT : 3    PWR : 2 ». Chaque appui bref incrémente uniquement son compteur, une seule fois. Le relâchement réarme le bouton sans compter. Les compteurs repartent à zéro au démarrage. La cible tactile, le marqueur, le disque animé et la télémétrie AXP2101 toutes les cinq secondes restent actifs.

## Approches

Je propose de réutiliser les interruptions GPIO asynchrones d’`esp-hal` et les temporisations Embassy déjà présentes. Le firmware n’interroge pas les entrées au repos. `button-driver` sait gérer les clics multiples, mais exige un appel périodique dont ce test n’a pas besoin. Les événements du PMIC demanderaient de gérer ses registres d’interruption et ne couvriraient pas BOOT. On ne porte pas le C : la démo Waveshare sert à vérifier le câblage et le comportement.

## Du contact à l’écran

Après le démarrage, le firmware lit BOOT sur GPIO0 (actif bas) et PWR sur GPIO3 (signal via un transistor). Pour le premier essai, démarrer boutons relâchés, journaliser les niveaux au repos puis les transitions stabilisées. Pour PWR, utiliser provisoirement le niveau opposé au repos comme appui et vérifier sur carte que l’incrément arrive à l’enfoncement. Si GPIO3 ne distingue pas les deux états, conserver la trace et réexaminer l’approche avant toute écriture sur l’AXP2101.

Chaque entrée attend son changement de niveau indépendamment de l’autre. L’anti-rebond confirme l’appui puis le relâchement après un délai initial de 20 ms, à ajuster d’après les mesures. Aucun maintien ne répète un appui. Seule la boucle Slint applique les événements avant le rendu. On ne change ni le bus I²C ni la gestion de l’alimentation. Les gestes multiples et les actions sur appui long sont hors périmètre.

## Vérification proposée

Les tests hôte couvrent le rebond, le maintien, le réarmement et l’indépendance des entrées. Compiler ensuite la cible Xtensa en release avec le verrou Cargo. Après accord distinct pour le flash, comparer dix appuis brefs par bouton aux deux compteurs et au journal série, en alternant les boutons. Vérifier aussi un maintien de BOOT après démarrage, sans maintenir PWR pour éviter une extinction. Contrôler en parallèle le tactile, l’animation et trois relevés successifs de télémétrie.

## Références matérielles

- [Schéma de la Waveshare ESP32-S3-Touch-AMOLED-1.75C](https://files.waveshare.com/wiki/ESP32-S3-Touch-AMOLED-1.75C/ESP32-S3-Touch-AMOLED-1.75C-schematic.pdf)
- [Démo ESP-IDF de BOOT](https://github.com/waveshareteam/ESP32-S3-Touch-AMOLED-1.75C/blob/main/examples/esp-idf/04_Immersive_block/main/main.c#L452-L469)
