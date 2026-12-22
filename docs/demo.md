# Démo de la carte

Ce document décrit un tour de deux minutes qui montre chaque composant de la carte avec le firmware 0.6.1. Le firmware ne change pas : les écrans sont ceux de tous les jours, et un geste suffit pour chaque composant. Les mêmes écrans tournent dans une page web, qui reprend le code du firmware et simule le matériel.

**Sur la carte.** Posez-la à plat, branchez-la en USB et ne la bougez pas pendant les cinq premières secondes, car elle mesure alors sa position de repos. Attendez l'écran principal, qui affiche la ligne de batterie, la ligne d'état Wi-Fi, les compteurs BOOT et PWR, la ligne BLE, le disque jaune et les boutons « Jouer », du micro et « Relire ».

**Dans la page.** Lancez `scripts/web.sh`, qui compile la page puis la sert sur `http://127.0.0.1:8765/`. L'adresse locale est nécessaire, car les navigateurs n'ouvrent le micro que sur une adresse locale ou en HTTPS. Les réseaux de la page sont fictifs : `demo` (ouvert), `Voisin` (protégé, mot de passe `demo1234`) et `Bureau` (non pris en charge).

## Le tour

| Étape | Geste | Composant | Résultat attendu | Dans la page web |
| --- | --- | --- | --- | --- |
| 1 | Poser un doigt sur l'écran, puis le déplacer | Écran CO5300, PSRAM, tactile CST9217 | Un point blanc suit le doigt. Toute l'interface est dessinée dans un tampon en PSRAM. | Souris ou doigt sur le canevas. La PSRAM n'a pas d'objet. |
| 2 | Incliner la carte | Inertie QMI8658 (accéléromètre) | Le disque jaune glisse du côté incliné. | Curseurs « Gauche / droite » et « Haut / bas » du bloc « Inclinaison ». |
| 3 | Appuyer sur PWR, puis sur BOOT | Boutons PWR et BOOT | « PWR : 1 » puis « BOOT : 1 ». PWR monte le volume et BOOT le baisse, entre 0 et 4, et « Jouer (n/4) » suit le niveau. Gardez un niveau d'au moins 1 pour les étapes 4 à 6, car le niveau 0 coupe le son. | Boutons « BOOT » et « PWR » de la page. |
| 4 | Toucher « Jouer » | Codec ES8311 et haut-parleur | Un son sort au volume affiché. | Audio du navigateur. |
| 5 | Maintenir « Maintenir pour parler », parler, relâcher | ADC ES7210 et deux micros | Le bouton affiche « Enregistrement », puis « Écoute micro A » et « Écoute micro B » après le relâchement. Il affiche « Relâcher pour écouter » si la prise atteint cinq secondes. | Cliquer d'abord sur « Activer le micro », qui utilise le micro de l'ordinateur. Sans lui, le bouton affiche « Micros indisponibles ». |
| 6 | Toucher « Relire » | Flash (stockage) | La prise enregistrée est rejouée. Après un redémarrage, elle et le volume sont encore là. | La prise et le volume restent dans le stockage du navigateur. « Réinitialiser » les efface. |
| 7 | Toucher la ligne d'état, choisir un réseau, saisir le mot de passe, « Connecter » | Wi-Fi, heure HTTPS | L'écran de saisie affiche « Connexion… », puis l'écran principal revient et sa ligne d'état affiche l'heure de Paris. Un réseau ouvert se connecte sans écran de saisie. Un réseau déjà enregistré est rejoint au démarrage, et l'heure s'affiche alors sans ce geste. | Réseau simulé : choisir `Voisin` avec `demo1234`, ou `demo` sans mot de passe. |
| 8 | Lire la ligne BLE. Facultatif : avec une application comme nRF Connect, se connecter à `board-esp`, puis écrire un octet de `00` à `04` dans la caractéristique « Volume (0-4) » | Bluetooth LE | La ligne affiche « BLE : annonce », puis « BLE : connecté » avec un téléphone. Le volume réglé depuis le téléphone apparaît dans « Jouer (n/4) ». | Liste « Bluetooth (BLE) » : « En attente » ou « Connecté ». L'état est simulé, et le volume ne vient pas d'un téléphone. |
| 9 | Toucher la ligne d'état, puis « Mise à jour », puis « Rechercher » | Recherche de mise à jour (Wi-Fi) | L'écran affiche la version installée et le résultat de la recherche : « À jour » ou « Dernière version … ». Une nouvelle version est aussi annoncée sur l'écran principal par « Version … disponible ». | Choisir « Nouvelle version » dans la liste « Mise à jour » avant de toucher « Rechercher ». La version est fictive. |
| 10 | Toucher deux fois « Retour » et lire la ligne de batterie, puis rouvrir l'écran de mise à jour comme à l'étape 9 et toucher « Veille » | Alimentation AXP2101 et batterie | La ligne affiche « Batterie n % » (suivi de « , en charge » pendant la charge). L'écran s'éteint et la carte dort. Un toucher ou un bouton la réveille, sans être compté. La carte redémarre alors, et les compteurs reviennent à zéro. | Curseur « Charge » et cases « Batterie présente » et « USB branché ». La page affiche « La carte dort » pendant la veille. |

## Ce que la démo laisse de côté

- **Le gyroscope du QMI8658** n'est lu que dans le journal série. Aucun écran ne l'affiche.
- **Le signal de synchronisation LCD_TE** de l'écran n'est pas utilisé.
- **Le mode périphérique USB** a été abandonné en phase 17.
