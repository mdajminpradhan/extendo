#!/usr/bin/env bash
# Creates a stable self-signed code-signing identity ("Extendo Dev") in a dedicated keychain.
# Signing every build with the same certificate keeps the app's designated requirement stable,
# so macOS does not reset the Screen Recording permission after each rebuild (ad-hoc signatures change every build).
set -euo pipefail
NAME="Extendo Dev"
KC="$HOME/Library/Keychains/extendo-signing.keychain-db"
KCPASS="extendo"   # local-only keychain that holds nothing but this self-signed key

if security find-identity -p codesigning "$KC" 2>/dev/null | grep -q "$NAME"; then
  echo "Identity '$NAME' already exists"; exit 0
fi
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
cat > "$TMP/cert.conf" <<CONF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CONF
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$TMP/cert.conf" \
  -keyout "$TMP/key.pem" -out "$TMP/cert.pem" 2>/dev/null
openssl pkcs12 -export -legacy -inkey "$TMP/key.pem" -in "$TMP/cert.pem" -name "$NAME" \
  -out "$TMP/id.p12" -passout pass:extendo 2>/dev/null || \
openssl pkcs12 -export -inkey "$TMP/key.pem" -in "$TMP/cert.pem" -name "$NAME" \
  -out "$TMP/id.p12" -passout pass:extendo

[ -f "$KC" ] || security create-keychain -p "$KCPASS" "$KC"
security set-keychain-settings "$KC"            # no auto-lock
security unlock-keychain -p "$KCPASS" "$KC"
security import "$TMP/id.p12" -k "$KC" -P extendo -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KCPASS" "$KC" >/dev/null
# Add to the search list so codesign can find it.
EXISTING=$(security list-keychains -d user | tr -d '"' | xargs)
case " $EXISTING " in *" $KC "*) ;; *) security list-keychains -d user -s $EXISTING "$KC" ;; esac
echo "Created identity '$NAME' in $KC"
