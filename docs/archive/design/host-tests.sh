#!/bin/bash
set -eu
export PATH=$HOME/.cargo/bin:$PATH
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
shopt -s nullglob
crates=($HOME/.cargo/registry/src/*)
crate=${crates[0]}
flags=(--edition 2024)
rustc +1.100.1 --edition 2021 --crate-type rlib --crate-name embedded_hal "$crate/embedded-hal-1.0.0/src/lib.rs" -o "$work/libembedded_hal.rlib"
rustc +1.100.1 --edition 2021 --crate-type rlib --crate-name embedded_hal_async --extern embedded_hal="$work/libembedded_hal.rlib" "$crate/embedded-hal-async-1.0.0/src/lib.rs" -o "$work/libembedded_hal_async.rlib"
if [ $# -eq 0 ]; then set -- $(rg --color never -l '#\[cfg\(test\)\]' src); fi
for f; do
    printf '\n%s\n' "$f"
    rustc +1.100.1 "${flags[@]}" --test "$f" -L dependency="$work" --extern embedded_hal_async="$work/libembedded_hal_async.rlib" -o "$work/runner"
    "$work/runner" --color never --quiet
done
