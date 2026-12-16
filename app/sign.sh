#!/bin/sh
set -eu
dir="$HOME/Library/Application Support/Transcriber/signing"
keychain="$dir/transcriber.keychain-db"
name="Transcriber Local Signing"
item="Transcriber signing keychain"

if [ ! -f "$keychain" ]; then
  mkdir -p "$dir" && chmod 700 "$dir"
  password=$(openssl rand -hex 24)
  security add-generic-password -U -a "$USER" -s "$item" -T "" -w "$password"
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=%s\n[ext]\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\nbasicConstraints=critical,CA:false\n' "$name" > "$work/cert.cnf"
  /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$work/cert.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
  /usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -out "$work/id.p12" -passout "pass:$password"
  security create-keychain -p "$password" "$keychain"
  security import "$work/id.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign >/dev/null
  security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
else
  password=$(security find-generic-password -a "$USER" -s "$item" -w)
  security unlock-keychain -p "$password" "$keychain"
fi
security set-keychain-settings -lut 300 "$keychain"

identity=$(security find-identity -p codesigning "$keychain" | awk -v n="\"$name\"" 'index($0, n) { print $2; exit }')
codesign --force --deep -s "$identity" --keychain "$keychain" "$1"
security lock-keychain "$keychain"
