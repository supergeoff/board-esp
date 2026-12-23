#!/bin/sh
# Refait la copie de Stack UI que le badge et sa page embarquent, depuis un clone du dépôt stack-ui
# dont le chemin est l'argument :
#   scripts/sync-stack-ui.sh <chemin du clone de stack-ui>
# La copie tient dans ui/stack-ui/, réécrit ici et jamais modifié à la main : tokens.json, tokens.css,
# bundle.css, la police Figtree avec sa licence, et VERSION (hash court du commit copié).
# Seul changement : dans tokens.css, l'URL de la police perd son dossier fonts/, parce que la feuille
# et la police sont ici côte à côte.
# ui/stack_tokens.slint est écrit à la main ; model/tests/stack_tokens.rs le compare à cette copie.
set -eu

if [ "$#" -ne 1 ] || [ ! -f "$1/tokens.css" ]; then
  echo "usage : $0 <chemin du clone de stack-ui>" >&2
  exit 2
fi
source_dir=$1
dest=$(cd "$(dirname "$0")/.." && pwd)/ui/stack-ui

# Un arbre modifié ferait mentir VERSION : la copie doit venir d'un commit.
status=$(git -C "$source_dir" status --porcelain)
if [ -n "$status" ]; then
  echo "le clone de stack-ui a des modifications non validées : la copie ne correspondrait à aucun commit" >&2
  exit 1
fi
version=$(git -C "$source_dir" rev-parse --short HEAD)

mkdir -p "$dest"
cp "$source_dir/tokens.json" "$source_dir/components/bundle.css" \
  "$source_dir/fonts/Figtree-Variable.ttf" "$source_dir/fonts/OFL.txt" "$dest/"
sed 's#url("fonts/Figtree-Variable.ttf")#url("Figtree-Variable.ttf")#' "$source_dir/tokens.css" > "$dest/tokens.css"
if ! grep -q 'url("Figtree-Variable.ttf")' "$dest/tokens.css"; then
  echo "l'URL de la police n'a pas été trouvée dans tokens.css : le @font-face a changé" >&2
  exit 1
fi
echo "$version" > "$dest/VERSION"
echo "Stack UI $version copié."
