#!/bin/sh
# Credentials are generated for this container network only.
set -eu
attempt=0
until rc alias set local http://rustfs:9000 "$ROOT_KEY" "$ROOT_SECRET" >/dev/null 2>&1 &&
      rc ls local/ >/dev/null 2>&1; do
    attempt=$((attempt+1))
    if [ "$attempt" -ge 60 ]; then echo "RustFS not ready" >&2; exit 1; fi
    sleep 1
done
rc mb local/echo-sync-test >/dev/null
rc admin policy create local/ echo-write /config/writer.json >/dev/null
rc admin policy create local/ echo-clean /config/cleanup.json >/dev/null
rc admin user add local/ "$WRITER_KEY" "$WRITER_SECRET" >/dev/null
rc admin user add local/ "$CLEANER_KEY" "$CLEANER_SECRET" >/dev/null
rc admin policy attach local/ echo-write --user "$WRITER_KEY" >/dev/null
rc admin policy attach local/ echo-clean --user "$CLEANER_KEY" >/dev/null
