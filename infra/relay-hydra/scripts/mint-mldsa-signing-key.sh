#!/usr/bin/env bash
# Mint the ML-DSA-44 key that signs the relay directory and revocation list ALONGSIDE the
# Ed25519 key (#2308). Owner only, once per environment.
#
#   - Private key -> SSM SecureString <prefix>/signing-key-mldsa44 (reconciler-only). The
#                    reconciler adds the ML-DSA-44 signature to every envelope from its next run.
#   - Public key  -> printed (base64 of the raw 1312 bytes). It goes to:
#                      * the GitHub secret AND variable POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY
#                        (desktop-release.yml bakes it; rebuild-verify.yml reads the variable),
#                      * terraform var relay_directory_mldsa_key_b64 (every relay node).
#
# Order matters (README "ML-DSA-44 directory signature"): mint, let the reconciler publish
# dual-signed artifacts (check with scripts/verify-directory.mjs and the dual key spec), THEN set
# the terraform var and the client secret. A verifier that pins the ML-DSA key refuses anything
# without the ML-DSA signature, so pinning before the signer signs takes the overlay down.
#
# Needs Node 24.7+ (node:crypto ml-dsa-44) and the aws CLI. Refuses to overwrite an existing
# parameter: replacing the key is a coordinated client release, not a re-run of this script.
#
# Usage: scripts/mint-mldsa-signing-key.sh [region] [param-name]
set -euo pipefail

REGION="${1:-us-west-2}"
PARAM="${2:-/pollis/relay-hydra/signing-key-mldsa44}"

command -v node >/dev/null || { echo "node (24.7+) required" >&2; exit 1; }
command -v aws >/dev/null || { echo "aws CLI required" >&2; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
umask 077

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="$TMP" node --input-type=module -e '
  import { generateKeyPairSync } from "node:crypto";
  import { writeFileSync } from "node:fs";
  import { mldsa44RawFromKey } from "'"$HERE"'/reconciler/envelope.mjs";
  const { publicKey, privateKey } = generateKeyPairSync("ml-dsa-44");
  writeFileSync(`${process.env.OUT_DIR}/signing.pem`, privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 });
  writeFileSync(`${process.env.OUT_DIR}/public.b64`, mldsa44RawFromKey(publicKey).toString("base64"));
'

aws ssm put-parameter \
  --region "$REGION" \
  --name "$PARAM" \
  --type SecureString \
  --value "file://$TMP/signing.pem" \
  --description "Pollis relay directory signing key (ML-DSA-44 private, PKCS8 PEM; #2308)" >/dev/null

echo "Stored the ML-DSA-44 signing key in SSM: $PARAM ($REGION)"
echo
echo "Public key (base64, raw 1312 bytes) — after the reconciler publishes dual-signed artifacts:"
echo "  GitHub secret + variable POLLIS_OVERLAY_DIRECTORY_MLDSA_KEY, terraform relay_directory_mldsa_key_b64:"
echo "  $(cat "$TMP/public.b64")"
