#!/bin/bash
# Makes the test certificates beside this file (README). TEST KEYS ONLY.
set -euo pipefail
cd "$(dirname "$0")"
command -v openssl >/dev/null && openssl x509 -help 2>&1 | grep -q -- -not_before ||
    { echo "make.sh: needs OpenSSL 3.4 or newer" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rm -f ./*.pem server.key

START=20200101000000Z END=22000101000000Z
CA='basicConstraints=critical,CA:TRUE'
SERVER='basicConstraints=CA:FALSE'

# key NAME [ALGORITHM...]: a private key, P-256 unless told otherwise.
key() {
    local name=$1; shift
    [ $# -gt 0 ] || set -- EC -pkeyopt ec_paramgen_curve:P-256
    openssl genpkey -quiet -algorithm "$@" -out "$work/$name.key"
}

# cert FILE SUBJECT KEY ISSUER EXTENSIONS [START END]: FILE.pem, signed by ISSUER ("CERT KEY"),
# or by its own key if that is "self".
cert() {
    local file=$1 subject=$2 key=$3 issuer=$4 extensions=$5 start=${6:-$START} end=${7:-$END}
    openssl req -new -key "$work/$key.key" -subj "/CN=$subject" -out "$work/csr"
    printf '%b\n' "$extensions" >"$work/ext"
    if [ "$issuer" = self ]; then
        set -- -signkey "$work/$key.key"
    else
        set -- -CA "${issuer% *}.pem" -CAkey "$work/${issuer#* }.key"
    fi
    openssl x509 -req -in "$work/csr" "$@" -extfile "$work/ext" \
        -not_before "$start" -not_after "$end" -out "$file.pem" 2>/dev/null
}

for name in root-a root-b root-b-other inter server; do key $name; done
key root-b-rsa RSA -pkeyopt rsa_keygen_bits:2048
cp "$work/server.key" server.key; chmod 644 server.key

# Two authorities.
cert root-a 'Sumi Test Root A' root-a self "$CA"
cert root-b 'Sumi Test Root B' root-b self "$CA"
# B's key in two more certificates: renewed, and signed by A.
cert root-b-renewed 'Sumi Test Root B' root-b self "$CA" 20210101000000Z
cert root-b-by-a 'Sumi Test Root B' root-b 'root-a root-a' "$CA"
# B's name with other keys: one of the same kind, one of another.
cert root-b-other 'Sumi Test Root B' root-b-other self "$CA"
cert root-b-rsa 'Sumi Test Root B' root-b-rsa self "$CA"
# An authority below A.
cert inter 'Sumi Test Intermediate' inter 'root-a root-a' "$CA"

# Servers, all with server.key: from A, from B and from the one below A.
cert good server server 'root-a root-a' "$SERVER\nsubjectAltName=DNS:sumi.test,IP:127.0.0.1"
cert from-b server server 'root-b root-b' "$SERVER\nsubjectAltName=DNS:sumi.test"
cert from-inter server server 'inter inter' "$SERVER\nsubjectAltName=DNS:sumi.test"
cert expired server server 'root-a root-a' "$SERVER\nsubjectAltName=DNS:sumi.test" \
    20200101000000Z 20210101000000Z
cert not-yet server server 'root-a root-a' "$SERVER\nsubjectAltName=DNS:sumi.test" \
    21900101000000Z 22000101000000Z
# Its name is under .tr. Many names, and none.
cert turkish server server 'root-a root-a' "$SERVER\nsubjectAltName=DNS:sumi.tr"
cert many-names server server 'root-a root-a' \
    "$SERVER\nsubjectAltName=DNS:a.test,DNS:*.b.test,IP:192.0.2.1,DNS:d.test,DNS:e.test"
cert no-name server server 'root-a root-a' "$SERVER"
# Signed by themselves: an ordinary server, and one marked as an authority.
cert self server server self "$SERVER\nsubjectAltName=DNS:sumi.test"
cert self-authority server server self "$CA\nsubjectAltName=DNS:sumi.test"
