#!/usr/bin/env bash
# Generate a code-signing identity for over-the-air JS updates (#1250, #2306).
# OWNER ONLY. NEVER commit the private key.
#
#   mobile/scripts/generate-ota-signing-key.sh <keyid> <firstVersion>
#   e.g. mobile/scripts/generate-ota-signing-key.sh ota-2026 1.0.47
#
# Writes:
#   ~/.pollis/ota-signing/<keyid>/private-key.pem   RSA-4096 private key -> Doppler, then delete
#   mobile/store/ota-code-signing-<keyid>.pem       self-signed X.509 code-signing certificate
#                                                   (10 years)            -> COMMIT this
# and prints the store/ota-signing-keys.json entry to add.
#
# The certificate is compiled into every prod build made after the entry is added
# (app.config.js embeds the LAST key in the registry); the app then refuses any
# OTA manifest not signed by that key. Binaries built earlier keep trusting the
# key they embedded, and the OTA pipeline keeps signing their updates and
# rollbacks with it (ota-publish.ts picks the key per runtime version from the
# store-build ledger). So a new key never strands an installed build; the old
# key is retired only once no build that embeds it is still in use.
#
# The key lives in exactly one place that can use it: the `ota-signing` GitHub
# environment (refs: main + mobile-ota-* tags), as the environment secret named
# in the registry entry, synced from Doppler. It is never on the update server.
#
# The certificate is made by @expo/code-signing-certificates (the library
# expo-updates ships), so it carries exactly the extensions the app's verifier
# demands: keyUsage digitalSignature, extKeyUsage codeSigning. expo-updates
# verifies rsa-v1_5-sha256 with any RSA key size; 4096 bits is ~140-bit classical
# strength, past the 2030 deprecation of 112-bit keys (NIST SP 800-131A).
set -euo pipefail

MOBILE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEYID="${1:-}"
FIRST_VERSION="${2:-}"

if ! [[ "$KEYID" =~ ^[a-z0-9][a-z0-9-]{0,31}$ ]] || ! [[ "$FIRST_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "usage: $0 <keyid: lowercase, digits, -> <firstVersion: x.y.z, the next store version>" >&2
  exit 2
fi

KEY_DIR="${POLLIS_OTA_KEY_DIR:-${HOME}/.pollis/ota-signing}/${KEYID}"
CERT_NAME="ota-code-signing-${KEYID}.pem"
CERT="${POLLIS_OTA_CERT_DIR:-${MOBILE}/store}/${CERT_NAME}"
SECRET="OTA_CODE_SIGNING_KEY_$(echo "$KEYID" | tr 'a-z-' 'A-Z_')"
YEARS="${POLLIS_OTA_CERT_YEARS:-10}"
BITS="${POLLIS_OTA_KEY_BITS:-4096}"

if [ ! -d "${MOBILE}/node_modules/@expo/code-signing-certificates" ]; then
  echo "error: mobile dependencies are not installed — run 'npx -y pnpm@10.25.0 install --ignore-workspace' in mobile/ first" >&2
  exit 1
fi

if [ -e "${KEY_DIR}" ] || [ -e "${CERT}" ]; then
  echo "error: ${KEY_DIR} or ${CERT} already exists — refusing to overwrite." >&2
  exit 1
fi

umask 077
mkdir -p "${KEY_DIR}"

(cd "${MOBILE}" && KEY_OUT="${KEY_DIR}/private-key.pem" CERT_OUT="${CERT}" YEARS="${YEARS}" BITS="${BITS}" KEYID="${KEYID}" \
  node --input-type=module -e '
  import { generateKeyPairSync } from "node:crypto";
  import { createRequire } from "node:module";
  import { writeFileSync, readFileSync } from "node:fs";
  import { assertCodeSigningCertificate, assertKeyMatchesCertificate } from "./scripts/ota/lib.ts";
  const require = createRequire(import.meta.url);
  const certs = require("@expo/code-signing-certificates");
  const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: Number(process.env.BITS) });
  const privateKeyPEM = privateKey.export({ type: "pkcs1", format: "pem" }).toString();
  const publicKeyPEM = publicKey.export({ type: "spki", format: "pem" }).toString();
  const keyPair = certs.convertKeyPairPEMToKeyPair({ privateKeyPEM, publicKeyPEM });
  const now = new Date();
  const notAfter = new Date(now);
  notAfter.setUTCFullYear(notAfter.getUTCFullYear() + Number(process.env.YEARS));
  const cert = certs.generateSelfSignedCodeSigningCertificate({
    keyPair,
    validityNotBefore: now,
    validityNotAfter: notAfter,
    commonName: "Pollis OTA updates",
  });
  certs.validateSelfSignedCertificate(cert, keyPair);
  writeFileSync(process.env.KEY_OUT, privateKeyPEM, { mode: 0o600 });
  writeFileSync(process.env.CERT_OUT, certs.convertCertificateToCertificatePEM(cert), { mode: 0o644 });
  // Prove the pair with the pipeline s own code before anyone stores it.
  const pem = readFileSync(process.env.CERT_OUT, "utf8");
  assertCodeSigningCertificate(pem);
  assertKeyMatchesCertificate(readFileSync(process.env.KEY_OUT, "utf8"), pem, process.env.KEYID);
  console.log("key and certificate match; certificate is a valid code-signing certificate");
')

umask 022
FINGERPRINT="$(openssl x509 -in "${CERT}" -noout -fingerprint -sha256 | cut -d= -f2)"

cat <<MSG

Generated:
  private key   ${KEY_DIR}/private-key.pem   (mode 600 — SECRET, RSA-${BITS})
  certificate   ${CERT}   (${YEARS} years)
  cert SHA-256  ${FINGERPRINT}

Next, in this order:

  1. Store the PRIVATE KEY in Doppler (project pollis, config prd_prod) as ${SECRET}
     (from a file, never pasted into a terminal):
       doppler secrets set ${SECRET} -p pollis -c prd_prod < "${KEY_DIR}/private-key.pem"
     Doppler must sync it ONLY to the GitHub environment \`ota-signing\` as the
     environment secret ${SECRET} — never as a repository secret. The signing job
     in .github/workflows/mobile-ota-release.yml passes it to the signer.
  2. Keep an offline copy, then delete ${KEY_DIR}/private-key.pem from this machine.
  3. In ONE PR: commit the certificate (\`git add -f mobile/store/${CERT_NAME}\`;
     *.pem is ignored), append this entry to mobile/store/ota-signing-keys.json,
     and set mobile/package.json "version" to ${FIRST_VERSION} if it is lower:

       { "keyid": "${KEYID}", "certificate": "${CERT_NAME}", "secret": "${SECRET}", "firstVersion": "${FIRST_VERSION}" }

     Record the cert SHA-256 above in the PR. Store builds from that commit on
     embed the new certificate (a new runtime version, as any certificate change
     is); every older build keeps getting updates signed with its old key.
  4. Keep the old key's secret until no build older than ${FIRST_VERSION} is in use
     (mobile/CLAUDE.md -> OTA updates -> Keys). Then delete it from Doppler and the
     environment; the pipeline then refuses to sign for those builds.

Never commit the private key.
MSG
