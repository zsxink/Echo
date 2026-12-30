#!/bin/sh
# Native RustFS 1.0.7 and rc 0.1.38. Only the temporary instance receives writes.
set -eu
umask 077
base=$(CDPATH='' cd "$(dirname "$0")" && pwd)
cd "$base/../../.."
for bin in "${RUSTFS_BIN:?set absolute path to rustfs}" "${RC_BIN:?set absolute path to rc}"; do
    case "$bin" in /*) test -x "$bin" || exit 2 ;; *) exit 2 ;; esac
done
work=$(mktemp -d "${TMPDIR:-/tmp}/echo-t20.XXXXXXXX")
cleanup() {
    for pid in "${proxy:-}" "${server:-}"; do
        if test -n "$pid"; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mkdir "$work/data" "$work/home" "$work/logs"
cat > "$work/openssl.cnf" <<'CONFIG'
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
export ECHO_SYNC_CA_PEM="$work/test.pem"
openssl req -x509 -nodes -newkey rsa:2048 -days 3 -config "$work/openssl.cnf" \
    -keyout "$work/test.key" -out "$ECHO_SYNC_CA_PEM" 2>"$work/openssl.log"
port=$(python3 -c 'import socket
with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    print(s.getsockname()[1])')
root="root-$(openssl rand -hex 5)"
secret=$(openssl rand -hex 20)
(
    cd "$work"
    exec env -i PATH="$PATH" HOME="$work/home" RUSTFS_ADDRESS="127.0.0.1:$port" \
        RUSTFS_VOLUMES="$work/data" RUSTFS_CONSOLE_ENABLE=false RUSTFS_ACCESS_KEY="$root" \
        RUSTFS_SECRET_KEY="$secret" RUSTFS_OBS_LOG_DIRECTORY="$work/logs" "$RUSTFS_BIN"
) >"$work/server.log" 2>&1 &
server=$!
export ECHO_SYNC_BUCKET=echo-sync-test ECHO_SYNC_REGION=us-east-1
export ECHO_T20_PID="$server" ECHO_T20_BUCKET_DIR="$work/data/$ECHO_SYNC_BUCKET"
export ECHO_T20_ACCESS_LOG="$work/access.log"
ECHO_SYNC_TEST_ACCESS_KEY="writer-$(openssl rand -hex 5)"
ECHO_SYNC_TEST_SECRET_KEY=$(openssl rand -hex 20)
ECHO_SYNC_ADMIN_ACCESS_KEY="clean-$(openssl rand -hex 5)"
ECHO_SYNC_ADMIN_SECRET_KEY=$(openssl rand -hex 20)
export ECHO_SYNC_TEST_ACCESS_KEY ECHO_SYNC_TEST_SECRET_KEY ECHO_SYNC_ADMIN_ACCESS_KEY ECHO_SYNC_ADMIN_SECRET_KEY
for policy in writer cleanup; do
    node -e 'const p = require(process.argv[1]);
        p.Statement[0].Action.push("s3:ListBucketVersions", "s3:GetBucketVersioning");
        console.log(JSON.stringify(p))' "$base/$policy.json" > "$work/$policy.json"
done
ln -s "$RC_BIN" "$work/rc"
(
    cd "$work"
    export HOME="$work/home" PATH="$work:$PATH" ROOT_KEY="$root" ROOT_SECRET="$secret"
    export WRITER_KEY="$ECHO_SYNC_TEST_ACCESS_KEY" WRITER_SECRET="$ECHO_SYNC_TEST_SECRET_KEY"
    export CLEANER_KEY="$ECHO_SYNC_ADMIN_ACCESS_KEY" CLEANER_SECRET="$ECHO_SYNC_ADMIN_SECRET_KEY"
    sed "s@http://rustfs:9000@http://127.0.0.1:$port@g;s@/config/@./@g" "$base/init.sh" > init.sh
    sh init.sh
)
kill -0 "$server"
node "$base/long-lived-proxy.mjs" "$port" "$work" &
proxy=$!
attempt=0
until test -s "$work/endpoint"; do
    kill -0 "$proxy"
    attempt=$((attempt + 1))
    test "$attempt" -lt 100 || exit 1
    sleep 0.1
done
ECHO_SYNC_ENDPOINT=$(cat "$work/endpoint")
export ECHO_SYNC_ENDPOINT
if test "$#" -eq 0; then
    set -- node scripts/verify/object-store-budget.mjs --scenario long-lived --commits 10000 --page-kib 32,64,128,256 --runs 3
fi
"$@"
