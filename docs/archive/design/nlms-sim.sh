#!/bin/bash
set -eu
export PATH=$HOME/.cargo/bin:$PATH
d=$(cd "$(dirname "$0")" && pwd)
w=$(mktemp -d)
trap 'rm -r "$w"' EXIT
reg=($HOME/.cargo/registry/src/*)
rustc +1.100.1 --edition 2021 --crate-type rlib --crate-name embassy_futures "$reg/embassy-futures-0.1.2/src/lib.rs" -o "$w/libembassy_futures.rlib"
{
 printf '#![allow(unused)]\n#[path="%s/src/bin/main/tone.rs"] mod tone;\n#[path="%s/src/bin/main/nlms.rs"] mod nlms;\n#[path="%s/src/bin/main/audio/diag.rs"] mod diag;\n' "$PWD" "$PWD" "$PWD"
 sed -n '1,$p' "$d/nlms-sim.rs"
 sed -n '/^type QueuedPlayback = (tone::PlaybackRequest, u32);$/p' src/bin/main/audio.rs
 sed -n '/^static VOLUME:/,/I2S0 uses DMA_CH1/p' src/bin/main/audio.rs
 sed -n '/^enum CaptureError {/,/^fn report(/p' src/bin/main/audio/experiment.rs | sed -e '/^fn report(/d' -e 's/pub(super) //g;s/super:://g;s/Instant::now().as_micros()/Instant::now().as_micros() as u64/g' -e "s/\.as_micros(),/\.as_micros() as u64,/g;s/Output<'static>/Output/g;s/I2sRxDmaTransfer<'static, Async, DmaRxStreamBuf>/Input/g;s/I2sTxDmaTransfer<'static, Async, DmaLoopBuf>/Clocks/g"
} > "$w/test.rs"
rustc +1.100.1 --edition 2024 --cfg 'feature="nlms"' --test --extern embassy_futures="$w/libembassy_futures.rlib" "$w/test.rs" -o "$w/test"
"$w/test" --test-threads=1 --color never sim_
