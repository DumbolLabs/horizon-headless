#!/usr/bin/env bash
# The unit tests that need the vanilla data, against what tools/ci/vanilla-data.sh prepared.
#
#   bash tools/ci/vanilla-unit-tests.sh "-p horizon-client -p horizon-client-lib"   # one Cargo run per argument
#
# verify runs these on runners with no vanilla data, where the tests that need it return early and pass without checking
# anything, so they go stale unnoticed. parity-main.yml and parity-hosted.yml run them with the data. The guard comes
# first: with HORIZON_TEST_RESOURCES unset or pointing at nothing, those tests would pass silently again, so a missing
# preparation fails here. Only the library tests of the two client packages, as proposed in the issue: the #[ignore]d
# prepared-resource tests stay out until they are known to pass with the data (--include-ignored).
set -euo pipefail
version=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' research-lock.json | head -1)
resources="$PWD/.local/horizon-client/$version"
for stamp in horizon-prepare.json horizon-resources.json; do
  if [ -z "$version" ] || [ ! -f "$resources/$stamp" ]; then
    echo "::error::no prepared vanilla data at $resources ($stamp missing): the unit tests that need it would pass without running"
    exit 1
  fi
done
scratch="$RUNNER_TEMP/horizon-unit-tests"
mkdir -p "$scratch/home" "$scratch/launcher" "$scratch/xdg-data" "$scratch/xdg-config"
export HORIZON_TEST_RESOURCES="$resources" HORIZON_HOME="$scratch/home" HORIZON_LAUNCHER_HOME="$scratch/launcher"
export XDG_DATA_HOME="$scratch/xdg-data" XDG_CONFIG_HOME="$scratch/xdg-config"
export HORIZON_NO_AUDIO=1 HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_TEST_LOOPBACK=1 RUST_MIN_STACK=16777216
[ $# -gt 0 ] || { echo "::error::no packages named"; exit 1; }
for packages in "$@"; do
  read -ra selection <<< "$packages"
  cargo test --locked "${selection[@]}" --lib
done
