#!/usr/bin/env bash
set -e

# The order is important. Dependencies must be published before the crates that depend on them.
PACKAGES=(
    "tari_mmr"
    "tari_storage"
    "tari_shutdown"
    "tari_metrics"
    "tari_max_size"
    "tari_script"
    "tari_hashing"
    "tari_comms_rpc_macros"
    "tari_common_sqlite"
    "tari_features"
    "tari_test_utils"
    "tari_common"
    "tari_comms"
    "tari_comms_dht"
    "minotari_ledger_wallet_common"
    "tari_common_types"
    "minotari_ledger_wallet_comms"
    "tari_service_framework"
    "tari_transaction_components"
    "tari_transaction_key_manager"
    "tari_node_components"
    "tari_p2p"
    "tari_libtor"
    "tari_core"
    "minotari_node_wallet_client"
    "minotari_wallet"
    "minotari_app_grpc"
    "minotari_node_grpc_client"
    "minotari_wallet_grpc_client"
    "minotari_app_utilities"
    "minotari_node"
    "minotari_console_wallet"
)

# Print the local version of a package, e.g. "5.7.0-pre.1". Read from the workspace members only:
# `cargo pkgid --package` is ambiguous when a registry copy of the same crate is also in the
# dependency graph (e.g. `tari_hashing`, which `tari_sidechain` pulls from crates.io).
package_version() {
    local package="$1"
    cargo metadata --no-deps --format-version 1 |
        jq --exit-status --raw-output --arg name "${package}" '.packages[] | select(.name == $name) | .version'
}

# Path of a crate in the sparse crates.io index, see
# https://doc.rust-lang.org/cargo/reference/registry-index.html#index-files
index_path() {
    local name="$1"
    case "${#name}" in
        1) echo "1/${name}" ;;
        2) echo "2/${name}" ;;
        3) echo "3/${name:0:1}/${name}" ;;
        *) echo "${name:0:2}/${name:2:2}/${name}" ;;
    esac
}

# Returns 0 if the given version is already on crates.io, 1 otherwise.
# A failed lookup (404, network problems, etc.) also returns 1, so we fall back
# to attempting the publish and letting cargo tell us the version already exists.
already_published() {
    local package="$1" version="$2" escaped

    # Escape the regex metacharacters that can appear in a semver string.
    escaped=$(sed 's/[.+]/\\&/g' <<<"${version}")

    curl --silent --fail --location --max-time 30 \
        "https://index.crates.io/$(index_path "${package}")" 2>/dev/null |
        grep -q "\"vers\"[[:space:]]*:[[:space:]]*\"${escaped}\""
}

# Runs cargo publish, tolerating the "already exists" error so that re-running
# the script after a partially completed upload does not abort the whole run.
publish() {
    local logfile exit_code

    logfile=$(mktemp)
    # `set -e` does not trigger here: without `pipefail` the pipeline reports
    # tee's exit code, so cargo's real status is read from PIPESTATUS instead.
    cargo publish "$@" 2>&1 | tee "${logfile}"
    exit_code=${PIPESTATUS[0]}

    if [ "${exit_code}" -ne 0 ] && grep -q "already exists on crates.io index" "${logfile}"; then
        echo "Version already exists on crates.io, skipping."
        exit_code=0
    fi

    rm -f "${logfile}"
    return "${exit_code}"
}

# Fail before uploading anything if PACKAGES lists a crate ahead of a workspace crate it depends
# on: `cargo publish` resolves that dependency from crates.io, so the run would stop part-way.
check_publish_order() {
    local metadata failed=0 index dependency
    local published=" "

    metadata=$(cargo metadata --no-deps --format-version 1)
    for index in "${!PACKAGES[@]}"; do
        while read -r dependency; do
            [ -n "${dependency}" ] || continue
            if [[ "${published}" != *" ${dependency} "* ]]; then
                echo "Error: ${PACKAGES[$index]} depends on workspace crate ${dependency}," \
                    "which is not listed before it in PACKAGES." >&2
                failed=1
            fi
        done < <(jq --raw-output --arg name "${PACKAGES[$index]}" \
            '.packages[] | select(.name == $name) | .dependencies[]
             | select(.path != null and .kind != "dev") | .name' <<<"${metadata}" | sort -u)
        published+="${PACKAGES[$index]} "
    done

    return "${failed}"
}

check_publish_order

for package in "${PACKAGES[@]}"; do
    version=$(package_version "${package}")

    if already_published "${package}" "${version}"; then
        echo "Skipping ${package} ${version}, already published on crates.io."
        continue
    fi

    echo "Dry-run Publishing ${package} ${version}..."
    publish --package "${package}" --dry-run
    echo "Publishing ${package} ${version}..."
    publish --package "${package}"
done

echo "All packages published successfully."
