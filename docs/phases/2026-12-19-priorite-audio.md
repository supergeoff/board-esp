# Phase 10 : priorité de la tâche audio

## Constat

La campagne d53a0ae a montré que l’affichage prive la tâche audio du processeur. Les deux threads tournent sur le même cœur avec la priorité 0. Quand l’écran est actif, la boucle de lecture RX attend jusqu’à 74 ms ; quand il est suspendu, elle n’attend pas plus de 4,5 ms. Les pauses relevées plus tôt, de 131,7 et 165,0 ms, ont dépassé les 128 ms de l’anneau en TDM et provoqué les rejets `rx_empty`. En stéréo, la marge est de 256 ms, et une pause de 132 ms avait déjà été relevée en lecture.

## Choix

Le thread audio passe à la priorité 1, comme le thread des entrées et du bus I2C, au-dessus de Slint. Il préempte alors l’affichage dès qu’un minuteur le réveille, au lieu d’attendre la fin d’une ou plusieurs images. Le thread audio rend la main à chaque attente de minuteur ou de DMA, si bien que l’écran garde le temps restant. Agrandir l’anneau RX aurait masqué la cause sans la traiter, et le premier essai des micros avait déjà fait disparaître le symptôme de cette façon sans l’expliquer.

Le choix de la priorité 0 visait à laisser Slint reprendre la main si une attente active du HAL sur la FIFO I2S restait bloquée. Avec la priorité 1, un tel blocage figerait l’écran. Ce cas n’a jamais été observé sur la carte. Le calcul NLMS d’environ 320 ms après chaque prise du firmware d’essai figera aussi brièvement l’écran, ce qui ne concerne pas le firmware normal.

## Validation

Sur le Mac, les tests hôte, les simulations et les deux compilations doivent réussir. Le seul changement attendu du firmware normal est la priorité du thread audio.

Sur la carte, chaque flash demande un accord distinct. Le firmware d’essai rejoue la campagne de 20 prises pendant que supergeoff fait glisser un doigt sur l’écran, hors du bouton, pour forcer les rafraîchissements. Le correctif est validé si toutes les prises sont complètes et si le plus long intervalle sans lecture de C1, C2 et C4 descend au niveau de C3, sous 10 ms. Le firmware normal est ensuite flashé pour vérifier sans régression le bip, la prise de cinq secondes et la lecture A puis B.
