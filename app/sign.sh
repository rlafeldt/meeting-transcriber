#!/bin/sh
set -eu
dir="$HOME/Library/Application Support/Transcriber/signing"
keychain="$dir/transcriber.keychain-db"
name="Transcriber Local Signing"
item="Transcriber signing keychain"
work=$(mktemp -d)
trap 'rm -rf "$work"; security lock-keychain "$keychain" 2>/dev/null || true' EXIT

if [ ! -f "$keychain" ]; then
  mkdir -p "$dir" && chmod 700 "$dir"
  password=$(openssl rand -hex 24)
  printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=%s\n[ext]\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\nbasicConstraints=critical,CA:false\n' "$name" > "$work/cert.cnf"
  /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$work/cert.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
  SIGNING_PASSWORD="$password" /usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -out "$work/id.p12" -passout env:SIGNING_PASSWORD
  security -i >/dev/null <<COMMANDS
add-generic-password -U -a "$USER" -s "$item" -T "" -w "$password"
create-keychain -p "$password" "$keychain"
import "$work/id.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign
set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain"
COMMANDS
  if ! security find-generic-password -a "$USER" -s "$item" >/dev/null 2>&1; then
    rm -f "$keychain"
    echo "The signing password could not be stored in your login keychain, so no signing identity was kept. Run this again." >&2
    exit 1
  fi
else
  password=$(security find-generic-password -a "$USER" -s "$item" -w)
  security -i <<COMMANDS
unlock-keychain -p "$password" "$keychain"
COMMANDS
  if ! security show-keychain-info "$keychain" >/dev/null 2>&1; then
    echo "The signing keychain $keychain could not be unlocked with the password stored in your login keychain." >&2
    exit 1
  fi
fi
security set-keychain-settings -lut 300 "$keychain"

identity=$(security find-identity -p codesigning "$keychain" | awk -v n="\"$name\"" 'index($0, n) { print $2; exit }')
if [ -z "$identity" ]; then
  echo "No signing identity named $name in $keychain. Delete that file and run this again to make a new one." >&2
  exit 1
fi
codesign --force --deep -s "$identity" --keychain "$keychain" "$1"
