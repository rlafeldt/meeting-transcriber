#!/bin/sh
set -eu
dir="$HOME/Library/Application Support/Transcriber/signing"
keychain="$dir/transcriber.keychain-db"
name="Transcriber Local Signing"
if [ ! -f "$keychain" ]; then
  mkdir -p "$dir" && chmod 700 "$dir"
  openssl rand -hex 24 > "$dir/password" && chmod 600 "$dir/password"
  password=$(cat "$dir/password")
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=%s\n[ext]\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\nbasicConstraints=critical,CA:false\n' "$name" > "$work/cert.cnf"
  /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$work/cert.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
  /usr/bin/openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -out "$work/id.p12" -passout "pass:$password"
  security create-keychain -p "$password" "$keychain"
  security set-keychain-settings "$keychain"
  security import "$work/id.p12" -k "$keychain" -P "$password" -T /usr/bin/codesign >/dev/null
  security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
fi
security unlock-keychain -p "$(cat "$dir/password")" "$keychain"
security find-identity -p codesigning "$keychain" | awk -v n="\"$name\"" 'index($0, n) { print $2; exit }'
