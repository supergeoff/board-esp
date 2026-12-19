# Phase 10 : campagne de diagnostic des coupures RX

## But

Les prises d’écho en TDM à quatre créneaux s’arrêtent souvent avec `rx_empty`, et supergeoff veut trancher toutes les pistes en une seule manipulation. Trois pistes restent ouvertes. Dans la première, la tâche audio, qui partage la priorité 0 et le cœur de Slint, cesse de lire pendant plus de 128 ms, alors que le tampon RX de 16 Kio ne couvre que 128 ms à 128 000 octets par seconde. Les rejets à 131,7 et 165,0 ms, ainsi que le `max_poll` de 132 ms relevé en lecture stéréo, vont dans ce sens. Dans la deuxième, le DMA lit à l’avance un lien vide quand l’anneau est presque plein, et il s’arrête quelques millisecondes après une lecture réussie, comme lors du rejet à 4 ms. Dans la troisième, l’émission en boucle du motif sur le même canal DMA perturbe la réception.

## Campagne

Un seul appui sur « Jouer », à un niveau non nul, lance une campagne automatique de 20 prises de 640 ms. Le firmware alterne quatre configurations dans l’ordre C1, C2, C3, C4, puis recommence, cinq fois. Cette alternance évite de confondre une configuration avec le temps écoulé depuis le démarrage.

| Config | Tampon RX | Émission pendant la prise | Écran Slint pendant la prise |
| --- | --- | --- | --- |
| C1, référence | 16 Kio | Motif | Actif |
| C2, grand tampon | 64 Kio | Motif | Actif |
| C3, écran suspendu | 16 Kio | Motif | Suspendu |
| C4, émission muette | 16 Kio | Zéros | Actif |

L’écran affiche l’avancement, puis la fin de campagne. Le niveau 0 ou un mute interrompt la campagne et coupe l’ampli. Un `DMA stop timeout` l’interrompt aussi, et il faut alors redémarrer la carte. Une prise rejetée n’arrête pas la campagne. Le firmware normal ne change pas.

## Mesures par prise

Chaque prise écrit une ligne après la coupure de l’ampli et l’arrêt confirmé des transferts. La ligne donne la configuration, le résultat (complet ou indicateurs de défaut), les octets copiés et le délai depuis la dernière lecture. Elle donne aussi le plus long intervalle entre deux passages de la boucle de lecture avec sa position dans la prise, et le minimum de place libre dans l’anneau RX. Pour C1 à C3, une prise complète ajoute le diagnostic de la première moitié et le résultat NLMS existants. C4 ne lance pas l’analyse, puisque son émission est muette. La campagne se termine par un tableau qui donne, par configuration, le nombre de prises complètes et de rejets `rx_empty`, ainsi que l’intervalle maximal observé.

## Lecture des résultats

- Si C2 ne rejette plus et que C1 rejette avec des intervalles proches de 130 ms, la tâche audio manque de temps processeur. Si C3 ne rejette plus non plus, Slint en est la cause, et le correctif portera sur la priorité ou le partage du cœur.
- Si C1 rejette avec un intervalle court et une place libre presque nulle, la deuxième piste est confirmée.
- Si C4 ne rejette plus alors que C1 rejette, l’émission simultanée est en cause.
- Si aucune configuration ne rejette, les rejets dépendent d’une condition que la campagne ne reproduit pas, comme la première prise après un démarrage ou un toucher de l’écran.

La campagne ne valide ni le temps réel ni l’annulation d’écho sur une voix. Le flash exige un accord distinct.

## Deuxième campagne : isoler la boucle d’affichage

La première campagne a montré que la boucle d’affichage bloque la lecture RX jusqu’à 74 ms, et que l’émission simultanée et la taille de l’anneau n’y sont pour rien. La relecture du correctif de priorité a relevé que l’ordonnanceur d’esp-rtos devrait déjà donner la main à une tâche de même priorité qui se réveille. Une pause de plusieurs dizaines de millisecondes suppose donc une section où les interruptions sont masquées. Le suspect principal est le journal : esp-println écrit sur l’USB JTAG dans une section critique. Le réglage C3 ne permettait pas de trancher, parce qu’il supprimait aussi le battement de cœur et les mesures de fluidité de la boucle d’affichage.

La deuxième campagne garde la priorité 1 de la tâche audio et l’anneau de 16 Kio. Un seul appui lance 20 prises, avec cinq réglages alternés quatre fois :

| Config | Rendu Slint | Transfert QSPI | Journal pendant la prise |
| --- | --- | --- | --- |
| C1, référence | Oui | Oui | Actif |
| C2, rendu seul | Oui | Non | Actif |
| C3, écran figé | Non | Non | Actif, battement de cœur compris |
| C4, transfert seul | Non, l’image précédente est renvoyée | Oui | Actif |
| C5, journal coupé | Oui | Oui | Coupé pendant la prise, puis rétabli |

Pendant toute la campagne, supergeoff fait glisser un doigt sur l’écran, hors du bouton, pour forcer les rafraîchissements et les journaux du tactile. L’anneau de 64 Kio et l’émission muette disparaissent, puisque la première campagne a répondu à leur sujet.

La relecture a aussi relevé deux écarts de la première campagne, que celle-ci corrige. D’abord, chaque prise, même rejetée, attend l’arrêt confirmé des deux moteurs DMA avant d’écrire sa ligne et avant la prise suivante ; un arrêt non confirmé interrompt la campagne. Ensuite, une prise qui ne reçoit pas de trame avant l’échéance de démarrage est seulement rejetée, sans arrêter la campagne.

Lecture des résultats :

- Si C1 ne dépasse plus 10 ms, la priorité suffit et l’hypothèse du masquage est écartée.
- Si C5 reste sous 10 ms alors que C1 dépasse, le journal bloque la carte.
- Sinon, C2 et C4 désignent le rendu ou le transfert, et C3 sert de témoin avec le journal actif.
