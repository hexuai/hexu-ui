#!/usr/bin/env bash
set -euo pipefail
# Cargo includes the package version in -C metadata. Keep the two root crate names
# from training so LLVM can still identify their functions on a point release.
# Cargo still selects the inputs and output filenames, including their hashes.
compiler=$1
shift
args=("$@")
name=
kind=
for ((i=0; i<${#args[@]}; i++)); do
  case "${args[i]}" in
    --crate-name) name=${args[i+1]} ;;
    --crate-type) kind=${args[i+1]} ;;
  esac
done
if [[ "$name" == hexu_ui && ( "$kind" == lib || "$kind" == bin ) ]]; then
  for ((i=1; i<${#args[@]}; i++)); do
    if [[ "${args[i-1]}" == -C && "${args[i]}" =~ ^metadata=([0-9a-f]{16})$ ]]; then
      dest="$HEXU_UI_PGO_NAMESPACE/$kind"
      if [[ -f "$dest" ]]; then
        read -r id < "$dest"
        [[ "$id" =~ ^[0-9a-f]{16}$ ]]
        args[i]="metadata=$id"
      else
        printf '%s\n' "${BASH_REMATCH[1]}" > "$dest"
      fi
      break
    fi
  done
fi
exec "$compiler" "${args[@]}"
