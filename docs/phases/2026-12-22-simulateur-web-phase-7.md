# Phase 7 : simulateur web

## Objectif et geste

L'interface de la carte doit pouvoir s'essayer dans un navigateur, sans carte ni flash, avec le même code d'application. Un changement d'écran se vérifie alors en quelques secondes, et le POC dispose d'une démonstration à montrer sans matériel.

Le geste de validation est le suivant. supergeoff ouvre la page, touche l'heure à la souris, choisit un réseau, tape le mot de passe et voit l'heure apparaître. Il incline la carte simulée avec un curseur et le disque se déplace. Il refait ensuite les mêmes gestes au doigt sur la carte, qui exécute le même code.

Les fonctions déjà validées sur la carte ne changent pas.

## État de départ

- L'essai de l'émulateur esp32sim est terminé, et sa conclusion est dans les Findings. Il affiche l'écran principal et la liste des réseaux du firmware, à condition de compiler une variante sans Bluetooth et d'utiliser un modèle de carte dérivé pour la 1.75C. Il ne remplace pas la page web.
- `ui/phase3.slint` décrit tous les écrans et ne dépend d'aucun matériel.
- `src/bin/main.rs` mélange la logique des écrans et le matériel. `WifiScreen`, `UpdateView`, `show_soak`, `show_storage`, `auto_sleep` et les fonctions `drain_*` appellent directement une trentaine de fonctions de `net`, `ota`, `audio`, `persist`, `power`, `soak`, `ble` et `https_time`.
- Une vingtaine de modules de `src/bin/main/` sont déjà purs et portent leurs tests (`networks`, `credentials`, `net_state`, `ota_logic`, `power_logic`, `soak_logic`, `tilt`, `tone`, `mic`…).
- `.cargo/config.toml` et `rust-toolchain.toml` imposent la chaîne Xtensa à tout le dépôt, y compris aux sous-dossiers.
- Un essai jetable a compilé `ui/phase3.slint` pour le navigateur avec le moteur de rendu logiciel de la carte. Sur les zones affichant les mêmes données, l'image est identique au pixel près à celle du firmware dans esp32sim, une fois ramenée en RGB565. Une image demande environ 1 ms sur le Mac, le clic fonctionne, et la page pèse 5,4 Mo, soit 1,6 Mo compressée.

## Approches

- **Logique partagée.** La logique des écrans passe dans une crate commune, derrière une interface « carte ». La page et le firmware fournissent chacun leur version de cette interface. Le firmware reste à la racine.
- **Découpage complet.** Comme la précédente, avec en plus le firmware déplacé dans `board-esp/`, comme le prévoit le plan. Les scripts de compilation et de release sont alors à reprendre, sans gain pour la page.
- **Interface seule.** La page reprend le fichier Slint et réécrit la logique. Le firmware ne change pas, mais les deux logiques peuvent diverger, et l'objectif du « même code d'application » n'est pas atteint.

**L'agent a recommandé la logique partagée, et supergeoff l'a retenue.** `docs/plan.md` est corrigé pour indiquer que le firmware reste à la racine.

## Conception

Les choix qui suivent sont ceux de l'agent, sauf mention contraire.

```mermaid
flowchart TB
    ui["ui/phase3.slint : les écrans"] --> model["model/ : logique des écrans et interface « carte »"]
    model --> fw["Racine : firmware (esp-hal, radio, audio, flash)"]
    model --> web["board-web/ : page web (navigateur et états simulés)"]
    fw --> carte["Carte, au doigt"]
    web --> nav["Navigateur, à la souris"]
```

**Crate `model/`.** Elle est en `no_std` avec `alloc`, et contient :

- la compilation de `ui/phase3.slint`, dont le composant généré sert aux deux cibles ;
- la logique des écrans extraite de `main.rs`, réunie dans un type `App` ;
- les modules purs et les types que cette logique utilise, avec leurs tests. `Command`, `UpdateStatus`, `BootInfo`, `StorageState` et `ReplayNotice` quittent donc les modules matériels. Les modules purs que seul le firmware utilise restent à leur place.

**Interface « carte ».** Un trait `Board` regroupe ce que les écrans demandent au matériel : envoyer une commande réseau et lire son état, lire l'état de la mise à jour, jouer un bip, enregistrer et relire, connaître la batterie, demander la veille, suivre l'essai de coexistence, lire l'état du BLE et l'heure. Il ne contient aucune fonction qui ne soit pas déjà appelée par les écrans. Le firmware l'implémente en renvoyant vers ses fonctions actuelles, sans en changer le comportement.

**Règles partagées.** Accepter ou refuser une demande (commande réseau, veille, essai, bip, prise ou relecture) dépend de règles écrites aujourd'hui dans les modules matériels. Celles qui ne sont pas encore des fonctions pures le deviennent et passent dans `model/`, à côté de `power_logic::blocker` et `soak_logic::check_start`. Chaque cible rassemble ses propres états puis appelle la même règle. La page ne réécrit donc aucune règle.

**Déroulement d'une image.** Les deux cibles appellent `App` à chaque image, avec l'heure en millisecondes, les touchers, les appuis et l'inclinaison reçus depuis l'image précédente. `App` met à jour l'interface et indique si la veille est demandée. Le rendu, le transfert vers l'écran, la mesure de cadence et le mode `nlms` restent dans le firmware.

**Crate `board-web/`.** Elle est compilée en WebAssembly avec la version stable de Rust que le projet utilise déjà pour ses tests, et garde son propre `Cargo.lock`. Ses réglages locaux remplacent ceux de la chaîne Xtensa, y compris l'option d'édition de liens `-nostartfiles`, que l'éditeur de liens WebAssembly refuse.

**Rendu.** La page utilise le moteur de rendu logiciel de la carte, en RGB565 et avec les mêmes polices embarquées, puis copie l'image dans un canvas rond de 466 pixels. Le moteur habituel de Slint pour le web dessinerait les textes autrement.

**Commandes de la page.** L'écran est au centre. À côté se trouvent deux boutons BOOT et PWR, deux curseurs d'inclinaison et les réglages des états simulés. Un bouton « Réinitialiser » efface ce que la page a gardé et redémarre la carte simulée.

| Fonction | Dans la page |
| --- | --- |
| Tactile | Souris, ou doigt sur un écran tactile |
| Inclinaison | Deux curseurs qui donnent l'accélération sur X et Y, traitée par le même calcul que sur la carte |
| Bip | Joué par le navigateur, à partir des mêmes échantillons et du même volume |
| Enregistrement | Micro du navigateur, après son autorisation, avec la même durée maximale. Un refus affiche « Micros indisponibles » |
| Volume et dernière prise | Gardés dans le navigateur, et conservés au rechargement |
| Batterie | Curseur de charge, cases « USB branché » et « Batterie présente » |
| Wi-Fi | Liste fixe de réseaux fictifs : un ouvert, un protégé et un non pris en charge. La page affiche le mot de passe fictif accepté, et tout autre est refusé. Le nom du réseau rejoint est gardé, et la carte simulée s'y reconnecte après une veille ou un rechargement, jusqu'à « Oublier » |
| Heure | Horloge de l'ordinateur, affichée une fois le réseau simulé rejoint |
| Mise à jour | Choix du scénario : aucune, nouvelle version, échec du téléchargement, ou installation annulée. La progression est simulée. Une installation réussie redémarre sur la nouvelle version et l'autre partition. Une installation annulée redémarre sur l'ancienne version avec « Dernière installation annulée », et la recherche suivante écarte la version annulée |
| BLE | Choix de l'état : en attente ou connecté |
| Essai de 10 minutes | Minuterie réelle et compteurs simulés, sans valeur de mémoire |
| Veille | Écran noir, puis redémarrage de l'interface au toucher ou par un bouton. La veille automatique suit la même règle que sur la carte |

La page indique que le réseau, la mise à jour et le BLE sont simulés. Elle n'envoie rien sur Internet et ne garde jamais le mot de passe tapé.

**Outils à installer sur le Mac.** La cible `wasm32-unknown-unknown` s'ajoute à Rust 1.100.1, et `wasm-bindgen-cli` s'installe dans la même version que la crate `wasm-bindgen` du projet. L'accord sur ce document vaut accord pour ces deux installations.

**Lancement.** Un script `scripts/web.sh` compile la page et la sert sur `localhost`, que les navigateurs exigent pour l'accès au micro. La page n'est pas publiée dans cette phase.

**Version.** Le firmware passe en 0.6.1. La table de partitions ne change pas, et aucune release n'est prévue pour cette phase.

**Hors de cette phase.** Sont exclus la publication en ligne, le Bluetooth ou le Wi-Fi réels depuis la page, esp32sim dans le dépôt ou en intégration continue, le déplacement du firmware, le changement de nom du composant `Phase3` et toute nouvelle fonction de la carte. Le 24 décembre 2026, supergeoff a voulu esp32sim comme dépendance de développement du dépôt, sans copie de son code et sans ajout à l'intégration continue.

## Laissé au constructeur

- Les noms et le découpage exact du trait `Board`, et l'ordre d'extraction de `main.rs`.
- La forme des entrées passées à `App`, tant que la trame de pile de `run_slint` reste sous la limite de Clippy.
- La disposition et le style de la page autour de l'écran.
- Les durées simulées du scan, de la connexion et du téléchargement.
- Le format de la prise gardée dans le navigateur.

## Validation

Sur le Mac :

1. Les tests des modules déplacés passent toujours, et de nouveaux tests couvrent `App` avec une fausse carte : connexion réussie, mot de passe refusé, réseau occupé, mise à jour disponible, refus de veille.
2. Le firmware compile par défaut, avec `nlms` et avec `ota-broken`. Sa taille est comparée aux 2 039 968 octets de la 0.6.0.
3. L'agent parcourt tous les écrans de la page dans un navigateur et vérifie que la console ne contient aucune erreur.
4. L'écran principal et la liste des réseaux de la page sont comparés pixel par pixel à ceux du firmware dans esp32sim, avec les mêmes données : l'émulateur reçoit les noms, les canaux et les signaux des réseaux fictifs par ses options `--wifi` et `--wifi-nearby`, et les lignes de l'heure et du BLE sont exclues. Tout écart est expliqué ou corrigé.
5. Un agent relit le code avant tout flash.

Sur la carte, le flash demande un accord distinct de supergeoff. L'agent vérifie dans le journal le démarrage, la connexion Wi-Fi, le BLE et la cadence, puis supergeoff refait une fois le geste de validation. La phase échoue si la cadence ou une fonction de la carte recule.

Les Findings reçoivent la taille de la page, l'effet sur la taille et la cadence du firmware, et ce qui n'a pas été vérifié.
