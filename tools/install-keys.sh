#!/usr/bin/env bash
# Run under tizenforge lock. Puts the signing keys of TV_SIGN_DIR in a folder on the TV that only root can read.
set -euo pipefail
: "${TV_SIGN_DIR:?set TV_SIGN_DIR}" "${TV_HOST:?set TV_HOST}"
work=$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/tv-keys.XXXXXX")
trap 'rm -rf "$work"' EXIT
chmod 700 "$work"
umask 077
for role in author distributor; do
    read_p12() { openssl pkcs12 -legacy -in "$TV_SIGN_DIR/$role.p12" -passin "file:$TV_SIGN_DIR/password" "$@"; }
    read_p12 -nocerts -nodes | openssl pkcs8 -topk8 -nocrypt -outform DER -out "$work/$role.key"
    # The certificate of the key comes first, and then its issuer.
    read_p12 -nokeys -clcerts | openssl x509 -outform DER -out "$work/$role.0.der"
    read_p12 -nokeys -cacerts | openssl x509 -outform DER -out "$work/$role.1.der"
done
tar -C "$work" -c . | ssh -o BatchMode=yes -o ConnectTimeout=5 "root@$TV_HOST" '
    set -e
    umask 077
    target=/opt/usr/tizenforge/sign
    mkdir -p /opt/usr/tizenforge
    chmod 755 /opt/usr/tizenforge
    rm -rf "$target.new"
    mkdir "$target.new"
    tar -C "$target.new" -xf -
    chown -R 0:0 "$target.new"
    chmod 700 "$target.new"
    chmod 600 "$target.new"/*
    rm -rf "$target"
    mv "$target.new" "$target"
    ls -ln "$target"
'
