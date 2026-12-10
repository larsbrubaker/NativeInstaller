#!/usr/bin/env bash
# Lets app repos sign their Windows packages through rust-app-release.yml's `sign-windows`
# (README.md, "Signing the Windows packages"). For each repo given (`Notewell` is larsbrubaker's,
# `owner/repo` anyone's), with the signing app registration's client ID in SIGNING_APP_ID:
#
# - adds a federated credential to that app registration for the subject
#   `repo:<owner>/<repo>:environment:windows-signing`, so a workflow job in that repo's
#   windows-signing environment can log in as the app, with no secret to leak or renew;
# - makes the repo's windows-signing environment, deployable from `v*` tags and `main` only;
# - sets the environment's AZURE_CLIENT_ID, AZURE_TENANT_ID and AZURE_SUBSCRIPTION_ID secrets.
#
# Needs `az` signed in to the tenant and subscription of the Artifact Signing account, and `gh`
# signed in with admin rights on the repos. Running it again changes nothing that is already set.
#
#   SIGNING_APP_ID=<client id> scripts/windows-signing-repo.sh Notewell HDTreeMap
set -euo pipefail

ENVIRONMENT=windows-signing
ISSUER=https://token.actions.githubusercontent.com

if [ $# -eq 0 ] || [ -z "${SIGNING_APP_ID:-}" ]; then
  echo "usage: SIGNING_APP_ID=<client id> $0 <repo> [<repo>...]" >&2
  exit 2
fi

tenant="$(az account show --query tenantId -o tsv)"
subscription="$(az account show --query id -o tsv)"
echo "tenant $tenant, subscription $subscription, app $SIGNING_APP_ID"

for repo in "$@"; do
  case "$repo" in */*) ;; *) repo="larsbrubaker/$repo" ;; esac
  echo "== $repo"
  gh repo view "$repo" --json name >/dev/null

  # Federated credential. The subject is exact: GitHub puts the environment's name in it, not
  # the tag, so one credential covers every release of the repo.
  subject="repo:$repo:environment:$ENVIRONMENT"
  existing="$(az ad app federated-credential list --id "$SIGNING_APP_ID" \
    --query "length([?subject=='$subject'])" -o tsv)"
  if [ "$existing" = "0" ]; then
    # Names allow letters, digits, - and _ (3 to 120).
    name="$(printf 'gh-%s-%s' "${repo//\//-}" "$ENVIRONMENT" | tr -c 'A-Za-z0-9_\n-' '-' | cut -c1-120)"
    az ad app federated-credential create --id "$SIGNING_APP_ID" --parameters "$(jq -n \
      --arg name "$name" --arg issuer "$ISSUER" --arg subject "$subject" \
      '{name: $name, issuer: $issuer, subject: $subject, audiences: ["api://AzureADTokenExchange"]}')" \
      >/dev/null
    echo "federated credential $name added"
  else
    echo "federated credential for $subject already there"
  fi

  # The environment, deployable from `v*` tags (releases) and main (manual test runs) only: a
  # workflow run on any other branch cannot sign.
  gh api -X PUT "repos/$repo/environments/$ENVIRONMENT" --input - >/dev/null <<'JSON'
{"deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}
JSON
  policies="$(gh api "repos/$repo/environments/$ENVIRONMENT/deployment-branch-policies" \
    --jq '.branch_policies[] | "\(.type // "branch") \(.name)"')"
  for policy in "tag v*" "branch main"; do
    if ! grep -qxF "$policy" <<<"$policies"; then
      gh api -X POST "repos/$repo/environments/$ENVIRONMENT/deployment-branch-policies" \
        -f type="${policy%% *}" -f name="${policy#* }" >/dev/null
      echo "deployment policy '$policy' added"
    fi
  done

  gh secret set AZURE_CLIENT_ID --repo "$repo" --env "$ENVIRONMENT" --body "$SIGNING_APP_ID"
  gh secret set AZURE_TENANT_ID --repo "$repo" --env "$ENVIRONMENT" --body "$tenant"
  gh secret set AZURE_SUBSCRIPTION_ID --repo "$repo" --env "$ENVIRONMENT" --body "$subscription"
done

# Entra allows 20 federated credentials on one app registration.
count="$(az ad app federated-credential list --id "$SIGNING_APP_ID" --query 'length(@)' -o tsv)"
echo "the app registration has $count of 20 federated credentials"
