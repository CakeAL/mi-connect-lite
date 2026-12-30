#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

failed=0

check_suppressions() {
  local pattern="$1"
  local baseline="$2"
  local label="$3"
  local count
  count="$(git grep -h -E "$pattern" -- '*.rs' ':(exclude)hyperos2-compat/**' | wc -l | tr -d '[:space:]')"
  if (( count > baseline )); then
    echo "structural lint debt grew: $label is $count, baseline is $baseline" >&2
    echo "Extract or simplify the function instead of adding another clippy allow." >&2
    failed=1
  else
    echo "$label: $count (baseline $baseline)"
  fi
}

check_suppressions 'clippy::too_many_lines' 32 \
  'clippy::too_many_lines suppressions'
check_suppressions 'clippy::too_many_arguments' 11 \
  'clippy::too_many_arguments suppressions'
check_suppressions 'clippy::struct_excessive_bools' 7 \
  'clippy::struct_excessive_bools suppressions'

if ! cmp -s \
  crates/mc-ffi/include/mc_ffi.h \
  macos/MiConnectLite/Sources/CMiConnectFFI/include/mc_ffi.h; then
  echo "the two mc_ffi.h copies have drifted; update both platform headers" >&2
  failed=1
else
  echo "mc_ffi.h copies are identical"
fi

# Each edition owns its lint budget and its pair of FFI headers.
if [[ -d hyperos2-compat ]]; then
  echo "HyperOS 2 Compatibility Edition"
  bash hyperos2-compat/scripts/check-structure.sh || failed=1
fi

exit "$failed"
