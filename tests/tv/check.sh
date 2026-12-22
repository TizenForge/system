#!/usr/bin/env bash
# Run under tizenforge lock.
set -euo pipefail
if (( $# != 3 )); then
    echo "Expected the three output directories from nix build" >&2
    exit 2
fi

absent() {
    tizenforge exec --root "test ! -e /opt/usr/apps/$1 && test ! -e /home/owner/apps_rw/$1 && echo unused" | grep -q '^unused'
}

installed=()
cleanup() {
    local id status=$?
    if (( status != 0 )) && [[ ${installed[*]} == *org.tfprobe.system* ]]; then
        tizenforge exec --root "dlogutil -d 2>/dev/null | grep -F '/org.tfprobe.system.home(' | tail -15" || true
        tizenforge exec --root "tail -20 /home/owner/apps_rw/org.tfprobe.system/data/org.tfprobe.system.log" || true
        tizenforge exec --root "cat /home/owner/apps_rw/org.tfprobe.system/data/tizenforge-loader.log" || true
    fi
    for id in "${installed[@]}"; do
        tizenforge exec --root "app_launcher -t $id" || true
        tizenforge uninstall "$id" || status=1
        if ! absent "$id"; then
            echo "Could not verify removal of $id" >&2
            status=1
        fi
    done
    exit "$status"
}
trap cleanup EXIT

for id in org.tfprobe.system org.tfprobe.checks org.tfprobe.launcher; do
    absent "$id" || { echo "Cannot confirm $id is unused" >&2; exit 1; }
    file=
    for dir in "$@"; do
        if [[ -f "$dir/$id.tpk" ]]; then file="$dir/$id.tpk"; fi
    done
    [[ -n "$file" ]] || { echo "Missing $id.tpk" >&2; exit 1; }
    installed=("$id" "${installed[@]}")
    tizenforge install --root --autostart "$file"
    tizenforge exec --root "app_launcher -s $id"
    log="/home/owner/apps_rw/$id/data/$id.log"
    marker="app: exit code 0"
    if [[ $id == org.tfprobe.system ]]; then
        marker="system: ready"
    else
        # The first worker bootstraps a root session through the TV's own sdbd.
        # An open tizenforge connection makes that bootstrap fail, so wait without one.
        sleep 12
    fi
    report=$(tizenforge exec --root "for i in \$(seq 50); do grep -qE 'system: ready|app: exit code' $log 2>/dev/null && break; sleep 1; done; tail -20 $log")
    printf '%s\n' "$report"
    grep -qF "$marker" <<< "$report"
    if [[ $id == org.tfprobe.system ]]; then
        # The TV can start another app of the package. Only the app that runs writes the log with its ID.
        for app in startup confirm settings; do
            tizenforge exec --root "app_launcher -s $id.$app; for i in \$(seq 10); do test -s ${log%.log}.$app.log && echo own-log && break; sleep 1; done" | grep -q '^own-log' ||
                { echo "The TV did not start $id.$app" >&2; exit 1; }
        done
    else
        [[ $(grep -c 'probe: .* passed in' <<< "$report") == 6 ]]
    fi
done
