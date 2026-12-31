#!/usr/bin/env bash
# Usage from the workspace root: bash scripts/performance/build-compiler-v2.sh OUTPUT [BASE_REV]
# Store binaries and independent build trees under OUTPUT, outside the source tree.
set -eu
mkdir -p "${1:?output directory required}"
out=$(cd "$1" && pwd)
base=${2:-6e48502}
revision=$(git rev-parse --verify "$base^{commit}")
snapshot="$out/source-$revision"
mkdir "$snapshot"
set -o pipefail
git archive "$revision" | tar -x -C "$snapshot"
# A prior uncommitted candidate can be supplied as a patch on BASE_REV.
if [[ -n ${BASE_PATCH:-} ]]; then
    git -C "$snapshot" apply --no-index - < "$BASE_PATCH"
fi
if [[ -f "$snapshot/crates/wake_bundler/src/session/planner.rs" ]]; then
    cp crates/wake_bundler/examples/compiler_v2_residency.rs "$snapshot/crates/wake_bundler/examples/"
fi
cp crates/wake_bundler/examples/compiler_v2_profile.rs "$snapshot/crates/wake_bundler/examples/"
export CARGO_PROFILE_RELEASE_LTO=false CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3}
for label in base head; do
    export CARGO_TARGET_DIR="$out/target-$label"
    # Reject an old build tree even when two snapshots have identical package versions.
    mkdir "$CARGO_TARGET_DIR"
    (
        if test "$label" = base; then cd "$snapshot"; fi
        cargo build --locked --release -p wake_bundler --example performance_scale \
            --example typescript_incremental --example compiler_v2_profile --example performance_project
        for probe in performance_scale typescript_incremental compiler_v2_profile performance_project; do
            cp "$CARGO_TARGET_DIR/release/examples/$probe" "$out/$label-$probe"
        done
        if [[ -f crates/wake_bundler/examples/compiler_v2_sessions.rs ]]; then
            cargo build --locked --release -p wake_bundler --example compiler_v2_sessions
            cp "$CARGO_TARGET_DIR/release/examples/compiler_v2_sessions" "$out/$label-sessions"
        fi
        if [[ -f crates/wake_bundler/examples/compiler_v2_residency.rs ]]; then
            cargo build --locked --release -p wake_bundler --example compiler_v2_residency
            cp "$CARGO_TARGET_DIR/release/examples/compiler_v2_residency" "$out/$label-residency"
            # Enable the allocator in the example only, leaving the compiler uninstrumented.
            cargo rustc --locked --release -p wake_bundler --example compiler_v2_residency \
                -- --cfg 'feature="stage-profile"'
            cp "$CARGO_TARGET_DIR/release/examples/compiler_v2_residency" "$out/$label-residency-meter"
        fi
    )
done
cargo build --locked --release -p wake_ecma_ast --example ast_layout
cp "$CARGO_TARGET_DIR/release/examples/ast_layout" "$out/layout"
cargo build --locked --release -p wake_bundler --example compiler_v2_work
cp "$CARGO_TARGET_DIR/release/examples/compiler_v2_work" "$out/compare-modes"
cargo build --locked --release -p wake_bundler --example compiler_v2_work --features stage-profile
cp "$CARGO_TARGET_DIR/release/examples/compiler_v2_work" "$out/work"
