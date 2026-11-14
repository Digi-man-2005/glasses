#!/bin/sh
# Code-signing identities for Glasses.app.
#   signing.sh create   make a self-signed "Glasses Local Signing" certificate in your login keychain
#   signing.sh trust    mark it trusted for code signing (macOS asks for your password once)
#   signing.sh list     show the code-signing identities codesign can use
#
# Why: macOS ties the Screen Recording permission to the app's code signature. An ad-hoc signature changes on every
# rebuild, so the permission would be asked again each time. A stable self-signed identity keeps it on THIS Mac.
# It means nothing to other Macs. For distribution use a Developer ID (see docs/packaging.md).
set -eu
NAME="Glasses Local Signing"
KC="$HOME/Library/Keychains/login.keychain-db"
case "${1:-}" in
create)
  if security find-certificate -c "$NAME" "$KC" >/dev/null 2>&1; then echo "'$NAME' already exists"; exit 0; fi
  T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
  cat > "$T/cfg" <<CFG
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=$NAME
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
CFG
  openssl req -x509 -newkey rsa:2048 -nodes -keyout "$T/key.pem" -out "$T/cert.pem" -days 3650 -config "$T/cfg"
  openssl pkcs12 -export -inkey "$T/key.pem" -in "$T/cert.pem" -out "$T/id.p12" -passout pass:glasses
  security import "$T/id.p12" -k "$KC" -P glasses -T /usr/bin/codesign
  echo "created '$NAME'. Next: signing.sh trust"
  ;;
trust)
  T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
  security find-certificate -c "$NAME" -p "$KC" > "$T/cert.pem"
  security add-trusted-cert -r trustRoot -p codeSign -k "$KC" "$T/cert.pem"
  echo "trusted for code signing"
  ;;
list) security find-identity -p codesigning ;;
*) sed -n '2,10p' "$0"; exit 2 ;;
esac
