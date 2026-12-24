# Badge vocal relié à Open WebUI

## Intention

supergeoff veut parler à son Open WebUI dehors, sans sortir son téléphone. Il appuie sur un badge, parle et entend la réponse dans ses écouteurs. L'échange se retrouve dans son compte Open WebUI, qu'il consulte ensuite par la PWA (l'application web installée) comme il le fait déjà.

Le badge est la carte ESP32-S3-Touch-AMOLED-1.75C de ce dépôt. Il n'a d'intérêt que s'il est nettement plus rapide que le téléphone : un geste, sans déverrouillage ni recherche d'application. C'est le critère de réussite du produit.

Ce document décrit le produit qui suit le POC, terminé le 22 décembre 2026. supergeoff a choisi de commencer par le simulateur web, relié à son vrai Open WebUI.

## Objectifs

- Enchaîner plusieurs questions à l'oral avec le mode conversation (Realtime) déjà configuré dans Open WebUI.
- Écrire chaque échange dans une conversation du compte, avec le même résultat qu'un appel passé depuis la PWA.
- Relire les derniers messages et changer de conversation depuis le badge.
- Utiliser une application Android minimale, qui sert seulement de relais et d'écran de configuration.

## Hors périmètre

- L'application n'affiche ni conversation, ni historique, ni champ de saisie. La PWA garde ce rôle.
- La première version n'envoie aucune alerte spontanée et ne permet pas d'approuver une action sur le badge.
- Le badge ne se connecte pas à Open WebUI par lui-même en Wi-Fi.
- Il n'y a ni mot d'éveil ni écoute permanente.
- iOS n'est pas visé.

## Ce que le produit ne doit pas devenir

- Un second client de chat à maintenir.
- Un objet qui enregistre sans un appui volontaire de supergeoff.
- Un badge qui oblige à sortir le téléphone pour un usage courant.

## Approches

| Approche | Avantage | Inconvénient |
| --- | --- | --- |
| **Application neuve, limitée au relais (retenue par supergeoff)** | Elle est petite, elle lui appartient et elle ne double pas la PWA. | La partie cliente de l'appel Realtime est à écrire et à suivre, car Open WebUI ne documente pas cet accès. |
| Version modifiée de Conduit | L'appel, la connexion au compte et l'historique existent déjà. | C'est un client de chat complet en Flutter, dont l'essentiel ne servirait pas. |
| Extension de l'application dictee | Le Bluetooth et le service Android existent. | Elle mélangerait deux usages, les enregistrements longs et la conversation. |
| Partage de connexion Wi-Fi | Aucune application n'est à écrire. | Il faut activer le partage à chaque usage, et les accès au compte seraient sur le badge. |

L'agent recommandait Conduit. supergeoff a préféré une application à lui, minimale.

## Vue d'ensemble

| Élément | Rôle |
| --- | --- |
| Badge | Capter la voix, afficher l'état et les textes, recevoir les gestes. Il ne contient aucun accès au compte. |
| Application Android | Tenir la liaison avec le badge, garder la session du compte, mener l'appel Realtime et jouer la réponse. |
| Open WebUI | Transcrire, répondre avec le modèle et ses outils, produire la voix, garder les conversations. |

La voix part du badge en Bluetooth. La réponse audio est jouée par le téléphone et ne revient jamais vers le badge. Le badge reçoit seulement du texte et des états.

## Usage

### Gestes

supergeoff a choisi le bouton PWR pour parler, car BOOT est trop petit. Un appui ouvre le micro, un second l'arrête et envoie la phrase. L'écran tactile sert à consulter et n'ouvre jamais le micro.

| Geste | Badge endormi | Badge éveillé, micro fermé | Micro ouvert | Réponse en cours |
| --- | --- | --- | --- | --- |
| Appui court sur PWR | Réveille et ouvre le micro | Ouvre le micro | Ferme le micro et envoie | Interrompt la réponse et ouvre le micro |
| Appui court sur BOOT | Réveille l'écran | Prépare une nouvelle conversation | Ferme le micro et jette la phrase | Coupe la voix, le texte continue de s'afficher |
| Toucher ou glissement | Réveille l'écran | Consulte, choisit une conversation | Sans effet | Consulte, sans interrompre |

supergeoff a demandé que BOOT serve aussi. PWR parle et envoie, BOOT annule ou repart de zéro :

- Une phrase jetée n'est ni soumise au modèle ni enregistrée dans la conversation. Le badge affiche « Phrase annulée ». L'application ferme l'appel et en ouvre un neuf à l'appui suivant, pour que la voix ne garde pas la phrase en mémoire.
- Pendant la réflexion, BOOT rend la réponse muette d'avance : elle sera seulement écrite. Le travail du modèle n'est pas arrêté. Un second appui sur BOOT, une fois la voix coupée, prépare une nouvelle conversation.
- La nouvelle conversation n'est créée que lorsqu'une phrase est comprise. Un appui accidentel ne perd donc rien, et l'ancienne conversation reste dans la liste.
- Depuis un écran consulté, BOOT revient à l'écran principal avec la nouvelle conversation. Il est sans effet pendant l'association et la confirmation d'oubli.

Au démarrage de la carte, BOOT maintenu sert toujours au flash. L'appui long sur PWR n'est pas utilisé, car le circuit d'alimentation peut s'en servir pour éteindre la carte. Branché en USB, le badge ne dort pas.

### Parler

1. supergeoff appuie sur PWR. Un bip très court indique qu'il peut parler, et le micro s'ouvre dès la fin du bip, sans attendre l'écran. Le bip se désactive dans l'application.
2. Le badge garde la voix en mémoire tant que le téléphone n'est pas joint, puis envoie le retard et continue en direct. L'application ouvre l'appel pendant ce temps.
3. supergeoff appuie de nouveau sur PWR quand il a fini. Il peut faire des pauses avant cet appui : aucune réponse ne part avant.
4. Le badge affiche la phrase comprise, l'état, puis le texte de la réponse. Le téléphone la dit à voix haute.
5. Pour enchaîner, il appuie de nouveau sur PWR. L'appel est resté ouvert, donc il n'y a pas de nouvelle connexion à attendre.
6. L'appel se ferme après une inactivité dont la durée initiale est de 20 secondes. Le badge se rendort 15 secondes après la fermeture ou le dernier geste.

Le compte d'inactivité s'arrête pendant que le modèle travaille ou que la réponse est dite. Il court pendant l'attente d'une approbation.

Si supergeoff oublie le second appui, le micro se ferme après 20 secondes sans parole. La phrase est envoyée si une parole a été comprise. Sinon, rien n'est envoyé, ce qui couvre aussi un appui accidentel dans une poche.

Pendant l'écoute, l'écran montre toujours clairement que le micro est ouvert.

### Texte de la réponse

Quand le modèle de la conversation répond, sa réponse écrite s'affiche, car elle est plus complète que la version dite. Quand la voix répond seule, par exemple à un bonjour, ses paroles s'affichent. Un texte long est coupé et finit par « Suite dans Open WebUI ».

### Sortie du son

| Situation | Comportement |
| --- | --- |
| Écouteurs ou casque connectés | La réponse est dite. |
| Aucun écouteur, réglage « Discret » (par défaut) | La réponse est seulement écrite sur le badge. Un appui long sur le texte fait dire la dernière réponse par le téléphone, qui en garde le son en mémoire vive jusqu'à la suivante. Une réponse affichée compte comme reçue. |
| Aucun écouteur, réglage « Haut-parleur » | La réponse est dite par le téléphone. Le micro est fermé pendant ce temps, donc le badge n'entend pas la réponse. |

Le micro est toujours celui du badge, pour que les écouteurs restent dans leur mode d'écoute normal.

### Changer de conversation et relire

- Un glissement horizontal ouvre la liste : « Nouvelle conversation », puis les dix conversations modifiées le plus récemment.
- Un toucher sur une ligne la choisit. Si un appel est en cours, l'application le ferme et en ouvre un autre dans la conversation choisie.
- Un glissement vers le haut ouvre les six derniers messages de la conversation courante, en texte simple. Un message long est coupé de la même façon.
- Au réveil, le badge reprend la conversation courante si le dernier échange date de moins de dix minutes. Sinon, il en prépare une nouvelle, créée seulement quand une phrase est comprise. Une conversation choisie dans la liste reste courante jusqu'à dix minutes après son dernier échange, ou après son choix si rien n'a été dit.
- La liste reçue lors de la dernière liaison reste lisible sans téléphone, avec la mention « Hors ligne ».

Le glissement inverse, ou un glissement horizontal, ferme l'écran consulté et revient à la question ou à la réponse en cours. Si une réponse arrive pendant la consultation, l'écran affiche « Réponse prête » sans changer de page.

### Réglages du badge

Un glissement vers le bas ouvre les réglages : batterie, téléphone associé, Wi-Fi, mise à jour et « Oublier le téléphone ». Les écrans Wi-Fi et mise à jour du POC gardent leur logique et prennent le nouveau style.

### Approbations

Si le modèle attend une approbation ou une réponse dans le chat, le badge affiche « À valider dans Open WebUI ». Le téléphone affiche une notification qui ouvre la conversation dans la PWA. La demande reste en attente dans Open WebUI même si l'appel se ferme.

### Fin d'appel pendant une réponse

Fermer l'appel n'annule pas le travail en cours : la réponse se termine dans la conversation et se lit dans la PWA ou sur le badge. Une nouvelle demande dite pendant ce travail remplace la précédente, comme dans la page web. Les actions déjà faites par les outils ne sont pas annulées.

## Style : Stack UI

supergeoff demande que les écrans du badge et la page du simulateur respectent Stack UI, le design system commun de ses outils. L'application Android le suit aussi, comme dictee.

| Surface | Application |
| --- | --- |
| Badge | Thème sombre uniquement. Les couleurs, les tailles de texte et les rayons viennent des jetons du design system. |
| Page du simulateur | `tokens.css` et `components/bundle.css` chargés tels quels, thèmes clair, sombre et système. |
| Application Android | Même méthode que dictee : jetons repris en Kotlin et comparés par un test. |

- La police est Figtree, embarquée partout. Le badge n'embarque que les graisses et les tailles utilisées.
- L'interface est neutre. Une couleur vive signale seulement un état, avec un mot à côté. Le micro ouvert se voit donc par sa forme et son libellé, pas seulement par une couleur.
- Aucune animation décorative n'est ajoutée. Le niveau du micro bouge parce qu'il montre que le badge entend.
- L'écran affiche environ 266 pixels par pouce. Toutes les mesures de Stack UI y sont donc multipliées par 1,6 : l'écran équivaut à un disque de 291 unités, le texte courant de 15 fait 24 pixels et une zone à toucher de 48 en fait 77.
- Aucun texte ni bouton n'est coupé par le bord rond de l'écran.
- Une copie de `tokens.json` et des feuilles de style est gardée dans le dépôt, avec le commit d'origine. Les couleurs Slint sont produites à partir de cette copie, et un test échoue si elles s'en écartent.
- Un besoin propre à l'écran rond, absent de Stack UI, est décrit ici et n'invente aucune couleur.

## Application Android

L'application est écrite en Kotlin, comme dictee, dans un nouveau dépôt sous licence GPLv3. Cette licence permet de reprendre du code de Conduit. Le nom de l'application reste à choisir par supergeoff avant la création du dépôt.

Elle comporte un seul écran, avec ces blocs :

| Bloc | Contenu |
| --- | --- |
| Badge | Associer, oublier, état de la liaison, batterie. |
| Compte | Adresse d'Open WebUI, connexion, déconnexion, nom du compte. |
| Conversation | Modèle utilisé pour une nouvelle conversation, sortie du son sans écouteurs, durée d'inactivité avant fermeture, bip. |
| Diagnostic | Dernière erreur, essai de la liaison, essai d'un appel avec le micro du téléphone. |

Un service de premier plan garde le lien Bluetooth prêt quand le téléphone est verrouillé. Sa notification permanente indique l'état et permet de l'arrêter.

### Session du compte

L'appel Realtime demande une session de compte et refuse les clés d'API. Open WebUI 0.14.2 prévoit une connexion pour les applications : l'application crée une demande (`/api/v1/auths/sessions/requests`), supergeoff l'approuve dans une page du serveur, puis l'application échange le code reçu contre une session renouvelable (`/api/v1/auths/sessions/exchange`).

La page s'ouvre dans le navigateur du téléphone, et non dans une page intégrée, pour que les clés d'accès (passkeys) fonctionnent. Le retour se fait sur une adresse locale écoutée par l'application. Aucun réglage du fournisseur d'identité n'est à changer. L'application garde la session chiffrée et ne voit jamais le mot de passe.

L'accès utilisé par un appel dure 15 minutes par défaut, et le serveur coupe l'appel à son expiration. L'application renouvelle donc l'accès et rouvre l'appel d'elle-même pendant une pause, avant cette limite. La conversation continue, avec une courte coupure.

Si la session n'est plus renouvelable, le badge affiche « Reconnecte-toi sur le téléphone » et une notification ouvre l'écran du compte.

### Appel Realtime

L'application joue le rôle tenu par la page web d'Open WebUI :

- Elle ouvre `/api/v1/audio/realtime` avec la session, le modèle et la conversation choisie.
- Elle envoie l'audio en PCM 16 bits mono à 24 kHz, après conversion du 16 kHz du badge.
- Elle fournit l'extrait de la conversation que la voix doit connaître.
- Quand la voix délègue une demande, elle la soumet au modèle de la conversation, suit la réponse, puis la rend à la voix.
- Elle attend le second appui sur PWR avant de demander une réponse. Open WebUI peut découper la prise de parole en plusieurs morceaux à chaque pause : l'application les réunit en une seule demande et un seul message.
- Au second appui, elle ajoute un court silence pour que le service termine le dernier morceau.
- Elle gère l'interruption par PWR et indique quelle part de la réponse a été entendue.
- Elle enregistre les phrases et les réponses dans la conversation, avec les mêmes données que la page web.

La référence est `src/lib/utils/realtime.ts` d'Open WebUI. L'implémentation de Conduit (`bridge_call_engine.dart` et ses tests) sert de second exemple. Une conversation existante garde son modèle. Le modèle réglé dans l'application ne sert qu'aux nouvelles.

Comme cet accès n'est pas documenté, l'application affiche la dernière version d'Open WebUI validée et signale, sans bloquer, un serveur plus récent. Un test rejoue le protocole contre un faux serveur, et le bloc Diagnostic permet l'essai réel après chaque mise à jour.

## Badge

Le firmware du badge remplace celui de démonstration dans ce dépôt. Le POC reste accessible par une étiquette Git. Le nouveau firmware reprend les pilotes, la veille, la mise à jour à distance et la saisie du Wi-Fi. Le disque d'inclinaison, l'enregistreur, l'essai de coexistence, le réglage du volume et la caractéristique Bluetooth Volume disparaissent. Le simulateur web montre les mêmes écrans. Le Wi-Fi reste éteint pendant l'usage, ce qui rend de la mémoire interne au Bluetooth et à l'audio. Il ne s'allume que sur demande, pour une mise à jour.

La capture audio du POC s'arrête à cinq secondes. Elle est à réécrire pour un flux continu. Pour la voix, un seul des deux micros suffit. Elle est captée à 16 kHz et compressée en ADPCM à 4 bits, soit environ 8 Ko/s au lieu de 32. Un bloc perdu ne doit pas dégrader les suivants : chaque paquet porte donc son numéro et l'état du décodeur.

### Liaison Bluetooth

- Le badge s'annonce au réveil et le téléphone s'y connecte. Une seule liaison est acceptée.
- L'association demande un code à six chiffres affiché sur le badge. Le lien est ensuite chiffré, et un téléphone non associé ne peut rien lire ni envoyer.
- Le service Bluetooth porte trois flux : la voix du badge vers le téléphone, les commandes et les états dans les deux sens, les textes du téléphone vers le badge.
- Les échanges portent un numéro de version. En cas d'écart, les deux côtés indiquent lequel mettre à jour.

### Veille

La veille profonde du POC est conservée, avec ses trois réveils : toucher, BOOT et PWR. PWR ouvre le micro, les deux autres allument seulement l'écran. Le délai actuel de deux minutes est remplacé par les 15 secondes décrites plus haut. Branché en USB, le badge reste éveillé.

## Pannes

| Situation | Ce que voit supergeoff |
| --- | --- |
| Téléphone injoignable | « Téléphone introuvable » après 10 secondes. La phrase déjà dite est abandonnée et le badge le dit clairement. |
| Pas de réseau mobile | « Pas de réseau ». Rien n'est envoyé plus tard. |
| Bluetooth coupé pendant l'appel | « Liaison Bluetooth coupée ». L'application attend 10 secondes le retour du badge, puis ferme l'appel. Ce qui est déjà enregistré reste dans la conversation. |
| Appel refusé | « Service vocal indisponible ». Open WebUI ne distingue pas un service occupé d'une panne. Le service n'accepte qu'un appel à la fois, donc l'application réessaie pendant quelques secondes, surtout après un changement de conversation. |
| Phrase non comprise | « Je n'ai pas compris ». Un appui sur PWR permet de recommencer. |
| Réponse du modèle en échec | La voix le dit, et le badge affiche « Échec ». |

Une phrase perdue n'est jamais rejouée plus tard, car elle pourrait déclencher une action hors de son contexte.

## Confidentialité

- L'audio reste en mémoire vive et n'est jamais écrit dans un fichier, ni sur le badge ni sur le téléphone.
- La liste et les derniers messages gardés par le badge restent en mémoire vive et disparaissent avec la veille profonde, sauf les titres de la liste, gardés en mémoire flash. « Oublier le badge » les efface.
- Les journaux ne contiennent ni texte de conversation, ni session.
- Les dépôts sont publics : aucune adresse de serveur ni donnée personnelle n'y figure.

## Ordre de réalisation

Chaque étape a son propre plan. Une étape commence quand la précédente est validée.

### Étape 1 : simulateur

**Écrans.** Le badge complet tourne dans la page, avec un téléphone fictif. Des réglages de la page déclenchent chaque situation du tableau « Pannes ». Les écrans vivent dans un nouveau fichier Slint et dans `model/`, à côté de ceux de la démonstration. Le firmware actuel n'est pas modifié et continue de compiler.

**Vraies réponses.** Un petit programme en Kotlin, le relais, tourne sur le Mac à la place du téléphone. La page lui envoie la voix du micro du Mac et reçoit les textes et les états. Le relais mène l'appel avec Open WebUI et joue la réponse sur le Mac.

```text
Étape 1 :  page du badge -> relais sur le Mac       -> Open WebUI
Ensuite :  vrai badge    -> même relais sur Android -> Open WebUI
```

- La logique du relais est un module Kotlin sans dépendance à Android. L'application le reprend tel quel. Il est créé dans le futur dépôt de l'application, d'abord local.
- La page et le relais échangent les mêmes messages que le badge et le téléphone. Seul le transport change.
- Le relais écoute uniquement sur l'adresse locale du Mac et refuse toute page autre que le simulateur, pour qu'un site ouvert dans le navigateur ne puisse pas s'en servir.
- L'adresse d'Open WebUI et la session restent dans un fichier du Mac lisible par supergeoff seul, hors des dépôts.
- La page permet toujours de choisir entre le téléphone fictif et le relais.

| Preuve | Si elle échoue |
| --- | --- |
| Le relais se connecte au compte et renouvelle la session. | Essayer le formulaire par courriel. |
| Un appel se déroule dans une conversation existante et s'affiche correctement dans la PWA. | Revoir le choix de Conduit avec supergeoff. |
| Une question coupée par une pause donne une seule réponse. | Garder la voix jusqu'au second appui, puis l'envoyer d'un bloc. |

### Étape 2 : essai jetable avec la carte

Cet essai précède la construction de l'application, car il porte le plus gros risque. Son code n'est pas conservé.

| Preuve | Méthode | Si elle échoue |
| --- | --- | --- |
| Le téléphone verrouillé rejoint le badge au réveil. | Réveils répétés, téléphone en poche, avec mesure du délai. | Garder le badge en veille légère avec une liaison ouverte, et mesurer son autonomie. |
| Le Bluetooth transporte la voix en direct. | Une minute de voix compressée, avec mesure du débit et des pertes. | Passer au codec Opus, plus lourd mais plus compact. |
| L'autonomie est acceptable. | Reportée au produit terminé : suivi du pourcentage de batterie en usage normal, sans multimètre. | Raccourcir le temps pendant lequel l'appel et le badge restent actifs après une réponse. |

supergeoff juge les délais et l'autonomie mesurés. Aucun seuil n'est fixé avant la mesure.

### Étape 3 : application Android

Elle ajoute au relais le Bluetooth, la connexion au compte, l'écran de configuration et le service en arrière-plan. Le bloc Diagnostic permet de la valider avec le micro du téléphone.

### Étape 4 : firmware du badge

Le firmware reprend les écrans du simulateur, puis ajoute la liaison et la voix. Il remplace alors la démonstration.

### Réglage de la fluidité

Le premier son de la réponse arrive aujourd'hui environ 2,8 secondes après la fin de la phrase, d'après la mesure du service vocal. Le modèle prend la plus grande part de ce délai. Le choix d'un modèle plus rapide pour la voix se fait dans le service vocal, en dehors de ce projet.

## Laissé au constructeur

- La forme des paquets Bluetooth et leurs identifiants.
- La bibliothèque réseau et l'organisation interne de l'application.
- Le découpage du code des écrans. Leur dessin suit la maquette `2026-12-23-badge-vocal-maquette.html`, validée par supergeoff.
- La méthode de réveil de l'application par Android, à choisir pendant l'essai.

## Répartition des agents

supergeoff demande que l'agent principal fasse l'analyse et l'orchestration, et délègue la réalisation à des agents Sonnet en effort low.

## Validation

À l'étape 1, supergeoff pose deux questions dans le simulateur, change de conversation et retrouve les échanges dans la PWA. Le produit complet est validé ainsi :

- Depuis un téléphone verrouillé en poche, supergeoff appuie sur PWR, pose une question, appuie de nouveau, entend la réponse dans ses écouteurs et enchaîne avec une seconde question.
- La conversation apparaît dans la PWA avec les deux questions et leurs réponses.
- Il choisit une autre conversation sur le badge, et la question suivante s'y ajoute.
- Il fait une pause de quelques secondes au milieu d'une question, et une seule réponse arrive, après le second appui.
- Il interrompt une réponse par PWR et pose aussitôt une autre question.
- Un toucher réveille le badge sans ouvrir le micro.
- Une conversation de plus de 15 minutes continue après la reconnexion automatique.
- Sans écouteurs, le téléphone ne parle pas avec le réglage par défaut.
- Chaque situation du tableau « Pannes » affiche le message prévu.
