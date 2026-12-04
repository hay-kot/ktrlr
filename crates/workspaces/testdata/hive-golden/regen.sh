#!/usr/bin/env bash
# Regenerates testdata/golden from Hive's own generator.
# Usage: regen.sh <hive checkout>
# The checkout is only cloned from; nothing is written into it.
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: $0 <hive checkout>" >&2
  exit 2
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
testdata="$(cd "$here/.." && pwd)"
hive="$(cd "$1" && pwd)"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

git clone --quiet --local --no-hardlinks "$hive" "$work/hive"

# The module root is the one that holds go.mod; agentws is a package inside it.
package=cmd/desktop/internal/app/agentws
cp "$here/golden_test.go" "$work/hive/$package/ktrlr_golden_test.go"

mkdir -p "$testdata/golden"
rm -f "$testdata/golden"/*.tree
(
  cd "$work/hive"
  KTRLR_GOLDEN_OUT="$testdata/golden" \
    KTRLR_GOLDEN_FIXTURES="$testdata/fixtures" \
    go test -run TestKtrlrGolden -count=1 "./$package/"
)

{
  echo "hive $(git -C "$work/hive" rev-parse HEAD)"
  go version
} >"$testdata/golden/SOURCE"
