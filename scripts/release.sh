#!/usr/bin/env bash
# Publie la release GitHub v<version> de board-esp (version lue dans Cargo.toml).
#
# Usage : scripts/release.sh [--features <liste>] [--notes <texte>] [--dry-run] [--yes]
#
#   --features   fonctionnalités Cargo passées à la compilation (ex. ota-broken)
#   --notes      texte de la release (par défaut : « Version <version> »), suivi des features
#   --dry-run    compile et produit board-esp.bin, puis s'arrête avant gh
#   --yes        publie sans poser la question : l'accord a été donné ailleurs (dans le chat)
#
# Le script exige un arbre Git propre et un commit déjà poussé. Il ne crée jamais la
# release sans une confirmation : la réponse « oui » tapée au clavier, ou --yes.
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"

features=""
notes=""
dry_run=0
yes=0
while [ $# -gt 0 ]; do
  case "$1" in
    --features) features=${2:?"--features demande une liste"}; shift 2 ;;
    --notes) notes=${2:?"--notes demande un texte"}; shift 2 ;;
    --dry-run) dry_run=1; shift ;;
    --yes) yes=1; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "release.sh : option inconnue : $1" >&2; exit 2 ;;
  esac
done

version=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)
if [ -z "$version" ]; then
  echo "release.sh : version introuvable dans Cargo.toml." >&2
  exit 1
fi
tag="v$version"
notes="${notes:-"Version $version"}

Features : ${features:-aucune}"

# 1. Arbre Git propre. Les dossiers locaux non suivis ne comptent pas.
dirty=$(git status --porcelain -- . ':(exclude).git-before-per-34' ':(exclude).superpowers')
if [ -n "$dirty" ]; then
  echo "release.sh : l'arbre Git contient des modifications non committées :" >&2
  echo "$dirty" >&2
  exit 1
fi

# Le dépôt est public : aucune donnée personnelle dans l'historique à publier.
scripts/check-private.sh

# 2. Étiquette absente, en local et sur GitHub.
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
  echo "release.sh : l'étiquette $tag existe déjà en local." >&2
  exit 1
fi
# `gh release create` réutilise une étiquette distante existante et ignore alors
# `--target` : une étiquette poussée sans release doit donc aussi être refusée.
# Code 2 : étiquette absente ; 0 : présente ; autre : erreur, donc refus.
set +e
git ls-remote --exit-code --tags origin "refs/tags/$tag" >/dev/null
remote_tag=$?
set -e
case $remote_tag in
  2) ;;
  0) echo "release.sh : l'étiquette $tag existe déjà sur GitHub." >&2; exit 1 ;;
  *) echo "release.sh : impossible de lire les étiquettes de GitHub (code $remote_tag)." >&2; exit 1 ;;
esac

commit=$(git rev-parse HEAD)
# Les références distantes doivent être à jour, sinon le contrôle lit des références périmées.
if ! git fetch --quiet origin; then
  echo "release.sh : impossible de mettre à jour les références distantes (git fetch origin)." >&2
  exit 1
fi
pushed=$(git for-each-ref --contains "$commit" --format='%(refname)' refs/remotes/)

# 4. Compilation release avec la chaîne Xtensa d'espup, comme le runner de .cargo/config.toml.
#    La chaîne la plus récente en tri de version est retenue (esp-16.10.0 avant esp-16.9.0).
xtensa_bin=$(ls -d "$HOME"/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin 2>/dev/null | sort -V | tail -n 1 || true)
if [ -z "$xtensa_bin" ]; then
  echo "release.sh : aucune chaîne Xtensa dans $HOME/.rustup/toolchains/esp/xtensa-esp-elf (installez-la avec espup)." >&2
  exit 1
fi
export PATH="$xtensa_bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/board-esp-mac-build}"

# --locked : la compilation ne doit pas réécrire Cargo.lock après le contrôle d'arbre propre.
# Les chemins gardés par les messages de panique perdent le dossier personnel. Le dossier du
# dépôt vient en dernier : rustc applique la dernière règle qui correspond.
remap="build.rustflags=[\"--remap-path-prefix=$HOME=/build\", \"--remap-path-prefix=$repo_root=/board-esp\"]"
cargo_args=(build --release --locked --config "$remap")
if [ -n "$features" ]; then
  cargo_args+=(--features "$features")
fi
echo "release.sh : compilation de $tag (features : ${features:-aucune})"
cargo +esp "${cargo_args[@]}"

elf="$CARGO_TARGET_DIR/xtensa-esp32s3-none-elf/release/board-esp"
if [ ! -f "$elf" ]; then
  echo "release.sh : ELF introuvable : $elf" >&2
  exit 1
fi

# 5. Image d'application seule, celle que la carte écrit dans une partition OTA. Sans
#    --merge, espflash ne la complète pas jusqu'à la taille de flash. Avec --merge, il
#    ajoute le bootloader, la table et un remplissage : l'image devient une copie complète
#    du flash, qui ne convient pas à une mise à jour.
out_dir="$CARGO_TARGET_DIR/release-assets"
mkdir -p "$out_dir"
out="$out_dir/board-esp.bin"
echo "release.sh : $(espflash --version)"
espflash save-image --chip esp32s3 "$elf" "$out"

scripts/check-private.sh "$out"

size=$(wc -c < "$out" | tr -d ' ')
sha=$(shasum -a 256 "$out" | cut -d ' ' -f 1)

# L'image doit tenir dans ota_0 (les deux slots ont la même taille, lue dans partitions.csv).
ota0_size=$(awk -F, '$1 ~ /^ota_0$/ { gsub(/ /, "", $5); print $5 }' partitions.csv)
if [ -z "$ota0_size" ] || [ "$size" -gt $((ota0_size)) ]; then
  echo "release.sh : l'image ($size octets) ne tient pas dans ota_0 (${ota0_size:-introuvable})." >&2
  exit 1
fi

echo "release.sh : $out"
echo "release.sh : taille $size octets ($(awk "BEGIN { printf \"%.2f\", $size / 1048576 }") Mio), ota_0 = $((ota0_size)) octets"
echo "release.sh : SHA-256 $sha"

if [ "$dry_run" -eq 1 ]; then
  if [ -z "$pushed" ]; then
    echo "release.sh : avertissement, le commit $commit n'est poussé sur aucune branche distante (la publication le refusera)."
  fi
  echo "release.sh : --dry-run, arrêt avant la publication."
  exit 0
fi

# 6. Le commit à publier doit être poussé : une branche distante doit le contenir.
if [ -z "$pushed" ]; then
  echo "release.sh : le commit $commit n'est poussé sur aucune branche distante." >&2
  exit 1
fi

# 7. Confirmation explicite avant toute publication.
if ! command -v gh >/dev/null 2>&1; then
  echo "release.sh : gh est introuvable, impossible de publier." >&2
  exit 1
fi
if [ "$yes" -eq 1 ]; then
  echo "release.sh : --yes, publication de $tag au commit $commit."
else
  printf "Publier %s sur GitHub au commit %s ? Tapez oui pour continuer : " "$tag" "$commit"
  read -r answer < /dev/tty || { echo; echo "release.sh : pas de terminal pour confirmer." >&2; exit 1; }
  if [ "$answer" != "oui" ]; then
    echo "release.sh : publication annulée."
    exit 1
  fi
fi

gh release create "$tag" "$out" --target "$commit" --title "$tag" --notes "$notes"
echo "release.sh : release $tag publiée."
