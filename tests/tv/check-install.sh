#!/usr/bin/env bash
# Run under tizenforge lock, after tools/install-keys.sh. Arguments: the outputs of .#test-service, .#install-probe and
# .#test-service-root, and an APK. Give - for .#test-service-root to test the installation over SDB.
set -euo pipefail
: "${TV_SIGN_DIR:?set TV_SIGN_DIR for signing the test packages}" "${TV_HOST:?set TV_HOST}"
if (( $# != 4 )); then
    echo "Expected three output directories from nix build and an APK" >&2
    exit 2
fi
on_tv() { ssh -o BatchMode=yes -o ConnectTimeout=5 "root@$TV_HOST" "$@"; }
system=org.tfprobe.system
probe=org.tfprobe.launcher
# An Android app has its APK as shared/res/app/<package ID>.apk.
wrappers() { on_tv 'for d in /opt/usr/apps/*; do [ -f "$d/shared/res/app/${d##*/}.apk" ] && echo "$d"; done' || true; }

for id in $system $system.root $probe; do
    on_tv "test ! -e /opt/usr/apps/$id && test ! -e /home/owner/apps_rw/$id" || { echo "$id is in use" >&2; exit 1; }
done
before=$(wrappers)
installed=()
cleanup() {
    local id status=$?
    if (( status != 0 )); then
        on_tv "cd /home/owner/apps_rw/$system/data; ls -la; for f in *.log* install; do echo \"== \$f\"; tail -n 30 \$f; done; dlogutil -d -v time | grep -E '$system|tizenforge|AUL_AMD|LAUNCHPAD' | tail -n 60" || true
    fi
    for id in "${installed[@]}"; do tizenforge uninstall "$id" || status=1; done
    for id in $(comm -13 <(echo "$before") <(wrappers)); do tizenforge uninstall "${id##*/}" || status=1; done
    if [[ $(wrappers) != "$before" ]]; then
        echo "The installed Android apps changed:" >&2
        diff <(echo "$before") <(wrappers) >&2 || status=1
    fi
    exit "$status"
}
trap cleanup EXIT
installed+=("$system"); tizenforge install --root --autostart "$1/$system.tpk"
if [[ $3 != - ]]; then installed+=("$system.root"); tizenforge install --root --autostart "$3/$system.root.tpk"; fi
installed+=("$probe"); tizenforge install "$2/$probe.tpk"
data=/home/owner/apps_rw/$probe/data
on_tv "mkdir -p $data && cat > $data/test.apk && chmod 644 $data/test.apk" < "$4"
sha256sum "$4" | cut -d' ' -f1 | on_tv "cat > $data/test.sha256 && chmod 644 $data/test.sha256"
on_tv "chown -R owner:users $data; dlogutil -c; app_launcher -s $system"
on_tv "for i in \$(seq 50); do grep -q 'system: ready' /home/owner/apps_rw/$system/data/$system.log 2>/dev/null && break; sleep 0.2; done; app_launcher -s $probe"
log=$data/$probe.log
# Answers for the user and keeps a picture of the first dialog, until the probe ends.
on_tv "cd /home/owner/apps_rw/$system/data
    put() { printf %s \"\$2\" > \$1.new; chown owner:system_share \$1.new; chsmack -a User::Pkg::$system \$1.new; mv \$1.new \$1; }
    put dump ''
    for i in \$(seq 6000); do
        grep -q 'app: exit code' $data/$probe.log 2>/dev/null && break
        job=\$(sed -n 1p install 2>/dev/null); answer=\$(cat $data/test.answer 2>/dev/null)
        if [ \"\$(sed -n 2p install 2>/dev/null)\" = confirming ] && [ -n \"\$answer\" ] && [ \"\$job\" != \"\$last\" ]; then
            for j in \$(seq 50); do app_launcher -S | grep -q '$system.confirm' && break; sleep 0.2; done
            [ \$j = 50 ] && echo 'no dialog' || echo \"dialog for \$(sed -n 6p install)\"
            for j in \$(seq 25); do [ -e frame.ppm ] && break; sleep 0.2; done
            last=\$job; put install.answer \"\$job \$answer\"
        fi
        sleep 0.1
    done"
on_tv "cat /home/owner/apps_rw/$system/data/frame.ppm" > "${TMPDIR:-/tmp}/confirm.ppm" || echo "no picture of the dialog"
report=$(on_tv "for i in \$(seq 1200); do grep -q 'app: exit code' $log 2>/dev/null && break; sleep 0.5; done; cat $log")
printf '%s\n' "$report"
grep -q 'probe: installation passed' <<< "$report"
