#!/usr/bin/env bash
# Refuse une donnée personnelle dans l'historique de HEAD, ou dans les fichiers donnés.
#
# Usage : scripts/check-private.sh [fichier...]
#         scripts/check-private.sh --pre-push   (appelé par le hook pre-push de Git)
#
# Le hook s'installe dans le dossier Git de chaque machine, dans hooks/pre-push :
#   #!/bin/sh
#   exec "<dossier-du-depot>/scripts/check-private.sh" --pre-push
#
# Les mots privés vivent hors du dépôt, une expression régulière étendue par ligne, dans
# ~/.config/board-esp/private-words. Le contrôle échoue si ce fichier manque.
set -euo pipefail
export LC_ALL=C

words="$HOME/.config/board-esp/private-words"
if [ ! -s "$words" ]; then
  echo "check-private.sh : liste des mots privés absente ou vide : $words" >&2
  exit 1
fi

# Motifs généraux : dossier personnel, adresse de messagerie courante, document Google.
general='/Users/[a-z]|[a-z]:[/\\]+Users[/\\]|/home/[a-z]+/|@(gmail|outlook|hotmail|icloud)\.|(docs|drive)\.google\.com/[a-z]'

# Code de grep : 0 trouvé, 1 rien trouvé, autre : erreur, donc refus.
refuse_if_found() {
  local code=0
  grep -a -i -n -E -e "$general" -f "$words" "$1" | cut -c1-200 | head -n 20 >&2 || code=${PIPESTATUS[0]}
  case $code in
    1) ;;
    *) echo "check-private.sh : donnée personnelle ou erreur de lecture dans $2." >&2; exit 1 ;;
  esac
}

# Toute l'histoire du commit est lue : un ancien historique ne peut pas repartir par erreur.
check_history() {
  git log -p --format='%an <%ae>%n%cn <%ce>%n%B' "$1" -- > "$history"
  refuse_if_found "$history" "l'historique de $1"
}

history=$(mktemp)
trap 'rm -f "$history"' EXIT
if [ $# -eq 0 ]; then
  check_history HEAD
elif [ "$1" = --pre-push ]; then
  # Git donne une ligne par référence ; un identifiant fait de zéros est une suppression.
  while read -r _ sha _ _; do
    case $sha in *[!0]*) check_history "$sha" ;; esac
  done
else
  for file in "$@"; do refuse_if_found "$file" "$file"; done
fi
echo "check-private.sh : aucune donnée personnelle trouvée." >&2
