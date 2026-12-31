#!/bin/sh
# Room generation against upstream's own BRIRs (golden/). The datasets come from a local ASH-Toolset
# repository (ASH_TOOLSET, default ../ASH-Toolset) at the commit that golden/README.md names: nothing
# is downloaded. Needs `cargo build --profile quick -p mac-app --bin ash-check`, or BUILD=release.
set -e
cd "$(dirname "$0")/.."
commit=8e36665b24880e4abd73f6dd924f1d839a2aab0e
repo=${ASH_TOOLSET:-../ASH-Toolset}
to=target/ash-data/$commit
if [ ! -d "$to/data" ]; then
  mkdir -p "$to.new"
  interim=data/interim
  git -C "$repo" archive "$commit" $interim/room_targets $interim/headphone_comp $interim/loudness_comp $interim/lf_brir \
    $interim/hrir/dh/h $interim/hrir/intrp $interim/hrir/hrir_metadata.csv $interim/low_frequency_roll-off_compensation.wav \
    $interim/reverberation/reverberation_metadata_v3.csv \
    $(for r in 003 006 015 043 148 202; do echo $interim/reverberation/datasets/AS-$r.npy; done) | tar -x -C "$to.new"
  mv "$to.new" "$to"
fi
exec "target/${BUILD:-quick}/ash-check" "$to/data" "$@"
