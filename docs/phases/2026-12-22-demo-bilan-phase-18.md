# Phase 18 : démo et bilan

## Objectif

La dernière phase du POC doit répondre à deux questions : la carte entière fonctionne-t-elle en Rust, et que gagne-t-on ou que perd-on par rapport au C ? La démo répond à la première, et un tableau de mesures répond à la seconde.

La phase est terminée quand la démo tourne sur la carte, que sa partie logicielle tourne dans la page web, et que le tableau compare la fluidité, la mémoire, la consommation et la taille du firmware.

## État de départ

**Démo.** Le firmware 0.6.1 utilise déjà chaque composant de la carte. Les mêmes écrans tournent dans la page web.

| Composant | Où il se voit dans la 0.6.1 | Dans la page web |
| --- | --- | --- |
| Écran CO5300 et PSRAM | Toute l'interface, dessinée dans un tampon en PSRAM | Écran identique, PSRAM sans objet |
| Tactile CST9217 | Tous les boutons, et le point blanc sous le doigt | Souris ou doigt |
| Boutons BOOT et PWR | Compteurs et volume | Boutons de la page |
| Inertie QMI8658 | Disque jaune, déplacé par l'accéléromètre | Curseurs |
| Codec ES8311 et haut-parleur | « Jouer » | Audio du navigateur |
| ADC ES7210 et deux micros | « Maintenir pour parler », relu en A puis en B | Micro de l'ordinateur |
| Alimentation AXP2101 et batterie | Ligne de batterie, bouton « Veille » | Simulée |
| Flash | Volume conservé, « Relire » | Stockage du navigateur |
| Wi-Fi | Liste des réseaux, heure HTTPS, recherche de mise à jour | Simulé |
| Bluetooth LE | Ligne BLE, volume réglable depuis un téléphone | État simulé |

Trois éléments restent hors de la démo : le gyroscope n'est lu que dans le journal, le signal de synchronisation LCD_TE n'est pas utilisé, et le mode périphérique USB a été abandonné en phase 17.

**Mesures C disponibles.** Elles ne suffisent pas pour conclure.

| Sujet | C | Rust | Comparable ? |
| --- | --- | --- | --- |
| Fluidité | 50 images/s, moyenne du benchmark LVGL (14 ms de calcul, 4 ms d'envoi) | 39,5 images/s sur un disque animé en phase 3 (1,7 ms de calcul, 23,3 ms d'envoi) ; 21,8 à 27,3 images/s pendant les animations de la 0.6.1 | Non, les scènes diffèrent. LVGL n'envoie que les zones modifiées, alors que le firmware envoie toujours l'écran entier |
| Mémoire | Aucune mesure | 52 octets libres au minimum dans la région interne de 64 Kio, 1 640 dans celle de 36 Kio (phase 14) | Non |
| Taille | 1 028 880 octets pour la démo LVGL, 241 968 pour le programme de veille | 2 040 464 octets pour la 0.6.1 | Non, les fonctions diffèrent |
| Consommation | Aucune mesure | Aucune mesure | Non |

## Approches

**Démo.** Trois formes ont été proposées : un nouvel écran qui coche chaque composant, une démo automatique, ou les écrans actuels avec un scénario écrit. **supergeoff a retenu les écrans actuels.** L'agent recommandait l'écran qui coche les composants.

**Comparaison.** Trois niveaux ont été proposés : un programme C équivalent avec l'écran et les radios, le même sans les radios, ou les mesures existantes. **supergeoff a retenu le programme C équivalent, recommandé par l'agent.** Récrire tout le firmware en C n'a pas été proposé, car l'effort dépasserait la réponse attendue.

**Consommation.** **supergeoff a choisi de noter « non mesurée ».** La carte ne mesure pas son courant et aucun multimètre n'est disponible. Le critère de fin est donc rempli avec une ligne sans chiffre, accompagnée de sa raison.

## Conception

Les choix qui suivent sont ceux de l'agent.

### Démo

Le firmware ne change pas et reste en 0.6.1. Un document `docs/demo.md` décrit un scénario de deux minutes, avec un geste et un résultat attendu par composant. Il indique à chaque étape ce que la page web reproduit et ce qu'elle simule. Le README pointe vers lui.

### Programmes de mesure

Deux programmes affichent les mêmes images et passent par les mêmes étapes. Le programme C est écrit dans `reference-c/bilan/`, avec ESP-IDF 6.1 dans le conteneur déjà utilisé, la bibliothèque de carte Waveshare 3.0.0 et LVGL 9.5.0. Le programme Rust est un binaire distinct, avec les pilotes et les versions du firmware. Il ne modifie pas le firmware normal.

**Scènes.** Elles ne contiennent aucun texte, car les polices des deux bibliothèques diffèrent.

1. **Disque.** Un disque de 64 pixels tourne sur un fond uni. Presque rien ne change d'une image à l'autre.
2. **Écran chargé.** Seize rectangles arrondis se déplacent ensemble et couvrent la dalle. Presque tout est à redessiner.

**Réglages d'affichage.** Chaque scène est mesurée avec deux réglages dans chaque langage. Le premier isole le langage et la bibliothèque, le second montre ce que chacun obtient avec un envoi réduit.

| Réglage | C avec LVGL | Rust avec Slint |
| --- | --- | --- |
| Conditions identiques | Un tampon plein écran en PSRAM, un seul cœur pour le dessin, envoi de l'écran entier, compilation optimisée pour la taille | Idem, ce qui correspond au firmware actuel |
| Envoi réduit | Réglages de Waveshare : bandes de 50 lignes, zones modifiées seules, dessin sur deux cœurs, compilation optimisée pour la vitesse | Zone modifiée seule, un cœur, compilation optimisée pour la taille |

Les deux langages utilisent un processeur à 240 MHz, une PSRAM à 80 MHz et un bus d'écran à 40 MHz.

**Déroulement.** Après le flash, chaque programme enchaîne ses mesures sans aucun geste : les scènes avec l'écran seul, puis les mêmes scènes après le démarrage du Wi-Fi et du BLE. Le Wi-Fi fait un scan sans rejoindre de réseau, et le BLE s'annonce sans connexion. Aucun mot de passe n'est donc nécessaire. Les résultats sortent sur le journal série.

**Mesures.**

| Mesure | Définition commune |
| --- | --- |
| Images par seconde | Transferts terminés, sur au moins trois fenêtres de cinq secondes par cas |
| Temps par image | Calcul et envoi, séparément quand le réglage le permet. En C, les bandes se calculent pendant que la précédente part, et les deux temps se recouvrent |
| Mémoire interne occupée | Données statiques et code en RAM lus dans le fichier compilé, plus tas interne utilisé et piles, avant et après les radios |
| Mémoire interne libre | Minimum observé. Le firmware Rust réserve deux régions fixes, alors qu'ESP-IDF donne au tas toute la mémoire restante |
| PSRAM occupée | Tampons d'image et tas |
| Taille | Image d'application, en deux compilations : écran seul, puis écran et radios. Les deux langages sont compilés pour la taille, sauf `esp-radio`, compilé pour la vitesse comme dans le firmware |

**Protection de la carte.** Le firmware Rust range le réseau enregistré dans la partition `nvs`, dans un format que l'ESP-IDF ne connaît pas. Le programme C n'ouvre donc jamais cette partition : ni initialisation, ni effacement, ni calibration radio enregistrée. Il ne touche pas non plus à la partition `storage`. Il s'écrit seul dans `ota_0`, comme la référence C de la veille.

### Tableau final

Le tableau va dans les Findings, avec les conditions de chaque mesure. Il garde les résultats défavorables à Rust. La ligne de consommation porte « non mesurée », suivie de la seule différence établie : esp-hal choisit par défaut un mode de veille plus économe, qu'ESP-IDF n'utilise que sur demande.

Le bilan indique aussi ce que la comparaison ne couvre pas : l'audio, le TLS, la mise à jour à distance, le stockage, le texte à l'écran et une connexion Wi-Fi active.

**Hors de cette phase.** Sont exclus tout nouvel écran, l'envoi partiel dans le firmware normal, une release, la publication de la page web et la mesure de la décharge. Si l'envoi réduit apporte un gain net en Rust, le bilan le signale comme une suite possible.

## Laissé au constructeur

- L'emplacement du binaire Rust de mesure et la façon de compiler sa scène.
- La façon de passer d'un réglage à l'autre sans geste, par reconfiguration ou par redémarrage.
- La vitesse et la disposition exactes des scènes, tant que les deux programmes utilisent les mêmes valeurs.

## Répartition des agents

supergeoff a repris celle des phases 7 et 16 : Sonnet en effort low écrit le code, et Opus en effort low relit chaque tâche.

## Validation

Sur le Mac :

1. Les programmes C et Rust compilent dans leurs deux variantes, et leurs tailles sont relevées.
2. L'image du firmware normal garde sa taille de 2 040 464 octets, et ses tests passent toujours.
3. `scripts/web.sh` lance la page, et l'agent y suit le scénario de la démo sans erreur dans la console. Les étapes qui demandent un vrai micro s'appuient sur l'essai de supergeoff en phase 7.
4. Un agent relit le code, avec une vérification dédiée de l'absence d'accès à `nvs` et à `storage`.

Sur la carte, quatre flashs sont prévus, chacun avec un accord distinct :

1. le programme C en conditions identiques ;
2. le programme C avec les réglages de Waveshare ;
3. le programme Rust, qui contient les deux réglages ;
4. le retour au firmware 0.6.1.

Après le retour, l'agent vérifie dans le journal l'écran, le tactile initialisé, l'inertie, la batterie, le stockage, le réseau enregistré, l'heure et l'annonce BLE. supergeoff fait un seul geste, une prise de voix relue sur le haut-parleur. Le toucher, les boutons et la veille ont déjà été validés avec la 0.6.1 en phase 7.

La phase échoue si la carte ne retrouve pas son état initial, ou si une case du tableau autre que la consommation reste vide sans explication.
