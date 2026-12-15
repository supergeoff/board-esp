# Phase 3 : mesurer Slint sur le Waveshare

## Objectif

Le firmware anime un élément contrasté dans la zone visible de l’écran AMOLED 466 × 466. Sur COM3, il rapporte la cadence des trames effectivement envoyées. Le [plan du POC](<document-prive>) fixe le seuil à 20 images/s. Cette phase n’inclut ni tactile, ni simulateur, ni modification du pilote à titre préventif.

## Approches

**Recommandée : commencer en plein écran.** Slint dessine dans un tampon RGB565 de 434 312 octets en PSRAM. Le pilote CO5300 validé en phase 2 transmet ce tampon via QSPI à 40 MHz. Cette première mesure sépare le coût du rendu de celui du transfert en gardant le chemin écran connu.

**Alternative : envoyer d’emblée les zones modifiées.** Le rendu logiciel peut indiquer les régions à rafraîchir. Le transfert partiel réduit le nombre de pixels transmis, mais ajoute le découpage, la gestion du pas de ligne et l’alignement des fenêtres CO5300 avant même de savoir si cette optimisation est utile. Cette approche vient en repli si le plein écran reste durablement sous le seuil.

## Intégration

- Garder le worktree actuel et la version `esp-hal` 1.3.0, ainsi que le câblage et les buffers DMA internes qui ont passé la phase 2. Préserver séparément l’état de phase 2 avant de modifier le firmware.
- Compiler la scène `.slint` sur l’hôte. Essayer `slint` et `slint-build` 1.19.1, dont le manifeste amont requiert Rust 1.95. La compilation Xtensa `no_std` reste à vérifier. La cible utilise `compat-1-2`, `unsafe-single-threaded`, `libm` et `renderer-software`, sans backend de bureau. La GPLv3 est le choix du plan pour le firmware distribué avec Slint ; cette phase ne publie rien.
- Utiliser `MinimalSoftwareWindow` avec un tampon réutilisé de `Rgb565Pixel`. Réserver le tampon et le tas de Slint dans des plages disjointes, sans DMA direct depuis la PSRAM. Le pilote reçoit les valeurs RGB565 et reste responsable de l’ordre des octets sur le bus.
- Appeler Slint sur une seule tâche, hors interruption, avec une horloge monotone. Une animation de va-et-vient reste dans la zone visible. La boucle ne plafonne pas artificiellement la cadence à 20 images/s et cède la main à l’exécuteur entre les itérations.

## Vérification

- Conserver les tests hôte du pilote et du tampon. Tester la nouvelle logique qui calcule les statistiques avec des durées connues. Vérifier le build verrouillé pour l’ESP32-S3 sans modifier les versions de démarrage validées.
- Après accord explicite sur le flash, vérifier le démarrage sur COM3 et demander une confirmation visuelle de l’animation sur la dalle.
- Exclure le démarrage de la mesure. Sur trois fenêtres consécutives de cinq secondes, compter les trames dont le dernier transfert DMA est terminé et diviser par le temps réellement écoulé. Rapporter la cadence et les temps moyens de rendu et de transfert. Ce comptage mesure les trames envoyées par le contrôleur, pas le balayage physique de la dalle.
- Si la cadence reste sous 20 images/s, utiliser les mesures pour décider si le transfert partiel doit être testé avant de changer la fréquence QSPI.
