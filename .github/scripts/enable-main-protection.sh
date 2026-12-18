#!/usr/bin/env bash
set -euo pipefail

REPO="${1:-samuraisatoshi/v4agent}"
CHECK_CONTEXT="verify"

echo "[1/4] Checking repository visibility for $REPO..."
VISIBILITY="$(gh api "repos/$REPO" --jq .visibility)"
if [[ "$VISIBILITY" != "public" ]]; then
  echo "ERROR: $REPO is currently '$VISIBILITY'."
  echo "Switch visibility to 'public' in GitHub Settings first, then re-run this script."
  exit 1
fi

echo "[2/4] Enforcing Squash-only merges, Wiki, and automatic branch cleanup..."
gh api -X PATCH "repos/$REPO" \
  -F allow_squash_merge=true \
  -F allow_merge_commit=false \
  -F allow_rebase_merge=false \
  -F delete_branch_on_merge=true \
  -F has_wiki=true \
  -f squash_merge_commit_title=PR_TITLE \
  -f squash_merge_commit_message=PR_BODY >/dev/null

echo "[3/4] Enabling GitHub Private Vulnerability Reporting..."
gh api -X PUT "repos/$REPO/private-vulnerability-reporting" >/dev/null || true

upsert_ruleset() {
  local name="$1"
  local payload="$2"
  local existing_id
  existing_id="$(gh api "repos/$REPO/rulesets" --jq ".[] | select(.name == \"$name\") | .id" | head -n 1 || true)"
  if [[ -n "$existing_id" ]]; then
    echo "  Updating existing ruleset '$name' (id=$existing_id)..."
    gh api -X PUT "repos/$REPO/rulesets/$existing_id" --input - <<<"$payload" >/dev/null
  else
    echo "  Creating ruleset '$name'..."
    gh api -X POST "repos/$REPO/rulesets" --input - <<<"$payload" >/dev/null
  fi
}

echo "[4/4] Applying Linux-inspired branch rulesets (main, next, rc/*)..."

RULESET_MANDATORY_PR_CI="$(cat <<JSON
{
  "name": "main-mandatory-pr-and-ci",
  "target": "branch",
  "enforcement": "active",
  "bypass_actors": [],
  "conditions": {
    "ref_name": {
      "include": ["refs/heads/main"],
      "exclude": []
    }
  },
  "rules": [
    { "type": "deletion" },
    { "type": "non_fast_forward" },
    { "type": "required_linear_history" },
    {
      "type": "pull_request",
      "parameters": {
        "required_approving_review_count": 0,
        "dismiss_stale_reviews_on_push": true,
        "require_code_owner_review": false,
        "require_last_push_approval": false,
        "required_review_thread_resolution": true
      }
    },
    {
      "type": "required_status_checks",
      "parameters": {
        "strict_required_status_checks_policy": true,
        "do_not_enforce_on_create": false,
        "required_status_checks": [
          { "context": "$CHECK_CONTEXT" }
        ]
      }
    }
  ]
}
JSON
)"

RULESET_CODEOWNER_APPROVAL="$(cat <<'JSON'
{
  "name": "main-codeowner-approval",
  "target": "branch",
  "enforcement": "active",
  "bypass_actors": [
    {
      "actor_id": 5,
      "actor_type": "RepositoryRole",
      "bypass_mode": "pull_request"
    }
  ],
  "conditions": {
    "ref_name": {
      "include": ["refs/heads/main"],
      "exclude": []
    }
  },
  "rules": [
    {
      "type": "pull_request",
      "parameters": {
        "required_approving_review_count": 1,
        "dismiss_stale_reviews_on_push": true,
        "require_code_owner_review": true,
        "require_last_push_approval": true,
        "required_review_thread_resolution": true,
        "allowed_merge_methods": ["squash"]
      }
    }
  ]
}
JSON
)"

RULESET_NEXT_RC_PR_CI="$(cat <<JSON
{
  "name": "next-and-rc-mandatory-pr-and-ci",
  "target": "branch",
  "enforcement": "active",
  "bypass_actors": [],
  "conditions": {
    "ref_name": {
      "include": ["refs/heads/next", "refs/heads/rc/*"],
      "exclude": []
    }
  },
  "rules": [
    { "type": "deletion" },
    { "type": "non_fast_forward" },
    {
      "type": "pull_request",
      "parameters": {
        "required_approving_review_count": 0,
        "dismiss_stale_reviews_on_push": true,
        "require_code_owner_review": false,
        "require_last_push_approval": false,
        "required_review_thread_resolution": true
      }
    },
    {
      "type": "required_status_checks",
      "parameters": {
        "strict_required_status_checks_policy": true,
        "do_not_enforce_on_create": true,
        "required_status_checks": [
          { "context": "$CHECK_CONTEXT" }
        ]
      }
    }
  ]
}
JSON
)"

RULESET_NEXT_RC_CODEOWNER="$(cat <<'JSON'
{
  "name": "next-and-rc-codeowner-approval",
  "target": "branch",
  "enforcement": "active",
  "bypass_actors": [
    {
      "actor_id": 5,
      "actor_type": "RepositoryRole",
      "bypass_mode": "pull_request"
    }
  ],
  "conditions": {
    "ref_name": {
      "include": ["refs/heads/next", "refs/heads/rc/*"],
      "exclude": []
    }
  },
  "rules": [
    {
      "type": "pull_request",
      "parameters": {
        "required_approving_review_count": 1,
        "dismiss_stale_reviews_on_push": true,
        "require_code_owner_review": true,
        "require_last_push_approval": true,
        "required_review_thread_resolution": true,
        "allowed_merge_methods": ["squash"]
      }
    }
  ]
}
JSON
)"

upsert_ruleset "main-mandatory-pr-and-ci" "$RULESET_MANDATORY_PR_CI"
upsert_ruleset "main-codeowner-approval" "$RULESET_CODEOWNER_APPROVAL"
upsert_ruleset "next-and-rc-mandatory-pr-and-ci" "$RULESET_NEXT_RC_PR_CI"
upsert_ruleset "next-and-rc-codeowner-approval" "$RULESET_NEXT_RC_CODEOWNER"

echo "SUCCESS: '$REPO' branch protection rulesets (main, next, rc/*) are active."
gh api "repos/$REPO/rulesets" --jq '.[] | {id, name, enforcement}'
