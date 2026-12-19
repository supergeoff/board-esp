# Phase 10 : mesurer le NLMS avec la référence numérique

## But et approches

L’essai précédent a rejeté la voie 3 sur les prises complètes. On pourrait essayer la voie 2, dont la corrélation est meilleure, mais elle fait partie des deux voies à mesurer. Le choix retenu est de reconstituer sur la carte les échantillons PCM effectivement envoyés au haut-parleur, au niveau figé pour la prise. Le motif de 256 échantillons est déterministe, donc une seconde copie de la capture n’est pas nécessaire.

## Protocole

Le bouton « Jouer » et le firmware optionnel `--features nlms` restent inchangés. Le format est le TDM 4 créneaux à 16 bits et 16 kHz, avec une prise de 640 ms. Il n’y a aucun changement des gains, délais de capture, tampons ou indicateurs de défaut DMA, et le firmware normal conserve son comportement. L’ampli et les transferts s’arrêtent avant toute analyse. Une prise rejetée ne produit aucun rapport d’atténuation ou de durée.

Le recalage utilise la première moitié de la prise. Parmi les deux micros non écrêtés qui dépassent le plancher AC, la carte retient le pic de corrélation absolue le plus fort. Si aucun ne satisfait le critère de cohérence existant (`|r| ≥ 0,6`), elle signale qu’elle ne sait pas recaler le motif. En cas d’égalité, A prime. Le filtre utilise un décalage commun, modulo 256, de 32 échantillons avant le pic. Centrer le pic dans les 64 coefficients par micro couvre deux trajets séparés de 24 échantillons dans les deux sens, contrairement à une marge de 16. Les quatre créneaux gardent leurs statistiques de diagnostic ; le créneau 3 ne commande plus le filtre.

La carte mesure l’énergie brute et résiduelle sur la seconde moitié, conserve les gardes contre le silence et l’écrêtage et journalise la durée des deux filtres réunis, par bloc de 160 échantillons. Le journal identifie la référence numérique et le décalage retenu. Le montage teste l’atténuation du motif et le coût du filtre ; il ne valide ni le temps réel ni la préservation de la voix. Le flash exige un accord distinct.

## Validation après arrêt

Les commandes d’arrêt ne prouvent pas à elles seules que les deux moteurs de descripteurs sont au repos. Pour une prise complète, après coupure de l’ampli et arrêt RX puis TX, la carte vérifie `INLINK_PARK` et `OUTLINK_PARK` du canal 1, sans attente si les deux valent déjà 1. Elle rejette une prise dont l’arrêt n’est pas confirmé avant `STALL` (150 ms), puis vérifie les défauts RX/TX et le mute avant toute analyse si l’arrêt est confirmé. Un rejet antérieur conserve son diagnostic. Le temps par bloc comprend la régénération du motif.

## Diagnostic de la première moitié

La prise du 19 décembre avec 5cf2a97 a été rejetée par `WeakReference`, alors que le journal ne montrait que les corrélations de la seconde moitié. Le rapport doit donc donner, pour chaque micro et sur les 320 premières ms, le niveau RMS hors composante continue en unités PCM, la corrélation signée r, le retard modulo 256, le nombre d’échantillons écrêtés et le motif d’exclusion éventuel (niveau sous le plancher, écrêtage ou |r| inférieur à 0,6). Ces lignes sortent même quand le recalage échoue, toujours après la coupure de l’ampli et l’arrêt confirmé des transferts. Les seuils, les gains et la règle de choix du micro restent inchangés, afin que la prochaine prise isole la cause du rejet. Le firmware normal ne change pas et le flash exige un accord distinct.
