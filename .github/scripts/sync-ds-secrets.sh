#!/usr/bin/env bash
# Sync the Delivery Service secrets from Doppler into the Cloudflare Wrangler
# Secrets Store, one source of truth -> runtime (#515). Called by the
# delivery-deploy-{dev,prod} workflows from the pollis-delivery/ directory.
#
# Env in:
#   DOPPLER_TOKEN          service token scoped to the env's Doppler config
#   STORE_ID               Secrets Store id (account has a single store)
#   SECRET_PREFIX          DS_DEV_ or DS_PROD_ (namespaces dev/prod in one store)
#   INCLUDE_DEV_OTP        "true" to also sync DEV_OTP (dev only)
#   INCLUDE_DEV_GATE       "true" to also sync POLLIS_DEV_ACCESS_KEY (dev only;
#                          the dev gate's key, read by the Worker, #1242)
#   CLOUDFLARE_API_TOKEN / CLOUDFLARE_ACCOUNT_ID   for wrangler
set -euo pipefail

: "${DOPPLER_TOKEN:?}" "${STORE_ID:?}" "${SECRET_PREFIX:?}"
: "${CLOUDFLARE_ACCOUNT_ID:?}" "${CLOUDFLARE_API_TOKEN:?}"

# Keys the DS reads (pollis-delivery/src: main.rs direct reads + broker.rs
# from_env). All optional in the DS except TURSO_URL/TURSO_TOKEN; a key unset in
# Doppler is skipped so it never overwrites the store with an empty value.
KEYS=(
  TURSO_URL TURSO_TOKEN
  LOG_DB_URL LOG_DB_ADMIN_TOKEN
  RESEND_API_KEY
  LIVEKIT_API_KEY LIVEKIT_API_SECRET LIVEKIT_URL LIVEKIT_API_URL
  POLLIS_PSEUDONYM_KEY POLLIS_PSEUDONYM_KEY_PREVIOUS POLLIS_PSEUDONYM_OVERLAP_UNTIL
  R2_S3_ENDPOINT R2_ACCESS_KEY_ID R2_SECRET_KEY R2_BUCKET
  POLLIS_DS_METRICS_TOKEN
  EXPO_TOKEN
  APP_REVIEW_LOGIN
)
# TURSO_PLATFORM_TOKEN / TURSO_ORG / TURSO_DB left this list in #987, along with
# POST /v1/turso/token — the client read-token mint that was their only consumer.
# (Keep notes OUTSIDE the array: `scripts/check-ds-config.py` scrapes it verbatim
# and would read a comment's words as key names.)
if [ "${INCLUDE_DEV_OTP:-false}" = "true" ]; then
  KEYS+=(DEV_OTP)
fi
if [ "${INCLUDE_DEV_GATE:-false}" = "true" ]; then
  KEYS+=(POLLIS_DEV_ACCESS_KEY)
fi

SECRETS_JSON="$(doppler secrets download --no-file --format json)"

# Snapshot existing secrets (name -> id) once. `wrangler secrets-store secret
# update` takes --secret-id (NOT --name), so we must resolve the id for an
# existing entry; a fresh entry is created by name. Without this, a re-sync of
# an already-populated store fails (update rejects --name, create rejects a
# duplicate).
EXISTING_JSON="$(curl -fsS \
  "https://api.cloudflare.com/client/v4/accounts/${CLOUDFLARE_ACCOUNT_ID}/secrets_store/stores/${STORE_ID}/secrets?per_page=100" \
  -H "Authorization: Bearer ${CLOUDFLARE_API_TOKEN}")"

upsert() {
  local name="$1" value="$2" sid
  # Mask so the value never lands in workflow logs.
  echo "::add-mask::$value"
  sid="$(printf '%s' "$EXISTING_JSON" | jq -r --arg n "$name" 'first(.result[]? | select(.name==$n) | .id) // empty')"
  if [ -n "$sid" ]; then
    pnpm exec wrangler secrets-store secret update "$STORE_ID" \
        --secret-id "$sid" --value "$value" --scopes workers --remote >/dev/null
    echo "updated $name"
  else
    pnpm exec wrangler secrets-store secret create "$STORE_ID" \
        --name "$name" --value "$value" --scopes workers --remote >/dev/null
    echo "created $name"
  fi
}

for key in "${KEYS[@]}"; do
  value="$(printf '%s' "$SECRETS_JSON" | jq -r --arg k "$key" '.[$k] // empty')"
  if [ -z "$value" ]; then
    echo "skip $key (unset in Doppler)"
    continue
  fi
  upsert "${SECRET_PREFIX}${key}" "$value"
done

echo "Secrets sync complete (prefix ${SECRET_PREFIX})."
