#!/usr/bin/env bash
# A throwaway PostgreSQL cluster for the trlui-db tests. It never touches any
# other cluster.
#
#   scripts/test-postgres.sh start   create and start it, print the environment
#   scripts/test-postgres.sh stop    stop it and delete its folder
#
# PG_BIN names the folder of initdb and pg_ctl when they aren't on PATH.
set -euo pipefail

PORT=54329
DIR="${TMPDIR:-/tmp}/trlui-pg-test"
MARKER="$DIR/trlui-test-cluster"

die() {
    echo "test-postgres: $*" >&2
    exit 1
}

tool() {
    if [ -n "${PG_BIN:-}" ]; then
        [ -x "$PG_BIN/$1" ] || [ -x "$PG_BIN/$1.exe" ] || die "no $1 in PG_BIN=$PG_BIN"
        echo "$PG_BIN/$1"
    else
        command -v "$1" || die "$1 not found: add it to PATH or set PG_BIN"
    fi
}

# PostgreSQL on Windows needs Windows paths.
native() {
    if command -v cygpath >/dev/null; then
        cygpath -m "$1"
    else
        echo "$1"
    fi
}

# Git Bash would turn "/CN=x" into a Windows path.
ssl() {
    MSYS_NO_PATHCONV=1 openssl "$@" 2>/dev/null
}

ca() { # file name
    ssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj "/CN=Trlui test $1" \
        -addext 'basicConstraints=critical,CA:TRUE' \
        -addext 'keyUsage=critical,keyCertSign,cRLSign' \
        -keyout "$(native "$DIR/certs/$1.key")" -out "$(native "$DIR/certs/$1.crt")"
}

signed() { # file name, common name, extensions
    local certs
    certs="$(native "$DIR/certs")"
    printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n%s\n' \
        "$3" >"$DIR/certs/$1.ext"
    ssl req -newkey rsa:2048 -nodes -subj "/CN=$2" \
        -keyout "$certs/$1.key" -out "$certs/$1.csr"
    ssl x509 -req -days 30 -in "$certs/$1.csr" -CA "$certs/ca.crt" -CAkey "$certs/ca.key" \
        -CAcreateserial -extfile "$certs/$1.ext" -out "$certs/$1.crt"
    rm "$DIR/certs/$1.csr" "$DIR/certs/$1.ext"
}

start() {
    local initdb pg_ctl psql data
    initdb="$(tool initdb)"
    pg_ctl="$(tool pg_ctl)"
    psql="$(tool psql)"
    command -v openssl >/dev/null || die "openssl not found"
    [ ! -e "$DIR" ] || die "$DIR already exists: run '$0 stop' first"

    mkdir -p "$DIR/certs"
    echo "made by scripts/test-postgres.sh" >"$MARKER"
    data="$(native "$DIR/data")"

    "$initdb" -D "$data" -U trlui --auth=trust --encoding=UTF8 --no-locale >"$DIR/initdb.log" ||
        die "initdb failed, see $DIR/initdb.log"

    ca ca
    ca other-ca
    signed server localhost $'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth'
    signed client trlui_cert 'extendedKeyUsage=clientAuth'
    cp "$DIR/certs/server.crt" "$DIR/certs/server.key" "$DIR/certs/ca.crt" "$DIR/data/"
    chmod 600 "$DIR/data/server.key"

    # No Unix socket: its default folder may not be writable.
    cat >>"$DIR/data/postgresql.conf" <<EOF
listen_addresses = 'localhost'
port = $PORT
unix_socket_directories = ''
ssl = on
ssl_cert_file = 'server.crt'
ssl_key_file = 'server.key'
ssl_ca_file = 'ca.crt'
EOF

    # The server must not keep this shell's output open.
    "$pg_ctl" -D "$data" -l "$(native "$DIR/server.log")" -w start >"$DIR/pg_ctl.log" 2>&1 </dev/null ||
        die "the server didn't start, see $DIR/server.log"

    "$psql" -q -v ON_ERROR_STOP=1 -h localhost -p "$PORT" -U trlui -d postgres <<'EOF'
create user trlui_pw password 's3cret p@ss';
create user trlui_cert;
create database trlui_trust;
create database trlui_test;
EOF

    cat >"$DIR/data/pg_hba.conf" <<'EOF'
# The first matching line decides.
hostssl all         trlui_cert 127.0.0.1/32 cert
hostssl all         trlui_cert ::1/128      cert
host    trlui_trust all        127.0.0.1/32 trust
host    trlui_trust all        ::1/128      trust
host    all         all        127.0.0.1/32 scram-sha-256
host    all         all        ::1/128      scram-sha-256
EOF
    "$pg_ctl" -D "$data" reload >>"$DIR/pg_ctl.log" 2>&1

    echo "export TRLUI_TEST_POSTGRES_URL=postgres://trlui@localhost:$PORT/trlui_trust"
    echo "export TRLUI_TEST_POSTGRES_CERTS='$(native "$DIR/certs")'"
}

stop() {
    [ -f "$MARKER" ] || die "$DIR has no $(basename "$MARKER") file: not deleting it"
    local pg_ctl data
    pg_ctl="$(tool pg_ctl)"
    data="$(native "$DIR/data")"
    if "$pg_ctl" -D "$data" status >/dev/null 2>&1; then
        "$pg_ctl" -D "$data" -m immediate -w stop >/dev/null || die "the server didn't stop"
    fi
    rm -rf -- "$DIR"
}

case "${1:-}" in
    start) start ;;
    stop) stop ;;
    *) die "usage: $0 start|stop" ;;
esac
