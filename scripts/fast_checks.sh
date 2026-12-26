#!/usr/bin/env bash
# Fast checks for contributors and AI agents: the suites that need only cargo,
# without the components scripts/setup_dev_native.sh stages. ./run_tests.sh
# remains the full gate.
#
# Builds the pure-core library these suites need, exports its path, runs each
# step, prints its name, and exits non-zero if any step failed.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# rustup's cargo, even when the caller's shell has not sourced ~/.cargo/env.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"

TOOLCHAIN="$(sed -n 's/^channel = "\(.*\)"$/\1/p' native/pure_core/rust-toolchain.toml)"
command -v cargo >/dev/null 2>&1 || {
    echo "error: cargo not found; install rustup, then:" \
         "rustup toolchain install $TOOLCHAIN --component rustfmt,clippy" >&2
    exit 2
}
cargo "+$TOOLCHAIN" --version >/dev/null 2>&1 || {
    echo "error: Rust $TOOLCHAIN is not installed:" \
         "rustup toolchain install $TOOLCHAIN --component rustfmt,clippy" >&2
    exit 2
}

failed=()
step() {
    local label=$1
    shift
    printf '\n==> %s\n' "$label"
    if "$@"; then
        printf 'PASS: %s\n' "$label"
    else
        printf 'FAIL: %s (exit %d)\n' "$label" "$?" >&2
        failed+=("$label")
    fi
}

step "pure-core release build" cargo "+$TOOLCHAIN" build --release --locked \
    --manifest-path native/pure_core/Cargo.toml --target x86_64-unknown-linux-gnu
export NARWHAL_PURE_CORE="$ROOT/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so"

step "public-tree audit self-check" scripts/source_tools.sh audit --self-check
step "Linux release self-check" scripts/source_tools.sh linux-release self-check
step "Rust pure-core source gate" scripts/source_tools.sh pure-gate

step "public project organization" scripts/source_tools.sh project
step "public source closure" scripts/source_tools.sh completeness

printf '\n'
if ((${#failed[@]})); then
    printf 'FAST CHECKS FAILED (%d):\n' "${#failed[@]}" >&2
    printf '  - %s\n' "${failed[@]}" >&2
    exit 1
fi
echo "FAST CHECKS PASSED"
