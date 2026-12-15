#!/bin/sh
# No ambient AWS profiles. --configured reads only explicitly exported test variables.
set -eu
umask 077
base=$(CDPATH='' cd "$(dirname "$0")" && pwd)
cd "$base/../../.."
probe() {
    cargo test -p echo-object-store --test rustfs_contract -- --ignored
}
case "${1-}" in
    --configured) probe; exit 0 ;;
    --local) ;;
    *) echo "Usage: $0 --local | --configured" >&2; exit 2 ;;
esac
docker compose version >/dev/null
ECHO_LOCAL_TLS_DIR=$(mktemp -d "${TMPDIR:-/tmp}/echo-rustfs.XXXXXXXX")
export ECHO_LOCAL_TLS_DIR
project="echo-contract-$(openssl rand -hex 8)"
compose() { docker compose -p "$project" -f "$base/compose.yaml" "$@"; }
cleanup() {
    compose down --volumes --remove-orphans >/dev/null
    rm -rf "$ECHO_LOCAL_TLS_DIR"
}
ECHO_LOCAL_ROOT_KEY="root-$(openssl rand -hex 6)"
ECHO_LOCAL_ROOT_SECRET=$(openssl rand -hex 20)
ECHO_SYNC_TEST_ACCESS_KEY="writer-$(openssl rand -hex 5)"
ECHO_SYNC_TEST_SECRET_KEY=$(openssl rand -hex 20)
ECHO_SYNC_ADMIN_ACCESS_KEY="clean-$(openssl rand -hex 5)"
ECHO_SYNC_ADMIN_SECRET_KEY=$(openssl rand -hex 20)
export ECHO_LOCAL_ROOT_KEY ECHO_LOCAL_ROOT_SECRET ECHO_SYNC_TEST_ACCESS_KEY ECHO_SYNC_TEST_SECRET_KEY
export ECHO_SYNC_ADMIN_ACCESS_KEY ECHO_SYNC_ADMIN_SECRET_KEY
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
cat >"$ECHO_LOCAL_TLS_DIR/openssl.cnf" <<'CONFIG'
[req]
distinguished_name=dn
prompt=no
x509_extensions=server
[dn]
CN=localhost
[server]
subjectAltName=DNS:localhost,IP:127.0.0.1
extendedKeyUsage=serverAuth
basicConstraints=critical,CA:FALSE
CONFIG
ECHO_SYNC_CA_PEM="$ECHO_LOCAL_TLS_DIR/test.pem"
openssl req -x509 -nodes -newkey rsa:2048 -days 1 -config "$ECHO_LOCAL_TLS_DIR/openssl.cnf" \
    -keyout "$ECHO_LOCAL_TLS_DIR/test.key" -out "$ECHO_SYNC_CA_PEM"
compose up -d proxy
ECHO_SYNC_ENDPOINT="https://$(compose port proxy 9443)"
export ECHO_SYNC_ENDPOINT ECHO_SYNC_CA_PEM ECHO_SYNC_BUCKET=echo-sync-test ECHO_SYNC_REGION=us-east-1
attempt=0
until curl --max-time 2 -s --cacert "$ECHO_SYNC_CA_PEM" -o /dev/null "$ECHO_SYNC_ENDPOINT/"; do
    attempt=$((attempt+1))
    if [ "$attempt" -ge 15 ]; then echo "TLS proxy not ready" >&2; exit 1; fi
    sleep 1
done
probe
