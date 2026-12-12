#!/usr/bin/env bash
# Creates the public OxiTone repository on GitHub, pushes the local history
# and applies a small, safe set of settings for working with commits and PRs.
#
# Usage: scripts/create-github-repo.sh [owner]
#   owner defaults to the authenticated gh user. Run from the repository root.
#
# Branch protection on main requires only the CI job ("check": fmt, clippy,
# tests) to pass before a PR can be merged. There are no required reviews
# (a solo maintainer cannot approve their own PRs), no sign-off/DCO and no
# changelog checks. Admins may still push to main directly.

set -euo pipefail

REPO_NAME="oxitone"
DESCRIPTION="Performance-focused equalizer for PipeWire, written in Rust"
TOPICS=(rust pipewire equalizer audio linux slint)
CI_CHECK="check" # job id in .github/workflows/ci.yml

die() { echo "error: $*" >&2; exit 1; }

command -v gh >/dev/null || die "gh is not installed"
gh auth status >/dev/null 2>&1 || die "not logged in; run: gh auth login"

OWNER="${1:-$(gh api user --jq .login)}"
FULL="$OWNER/$REPO_NAME"

# Classic OAuth tokens need the 'workflow' scope to push .github/workflows.
scopes="$(gh api -i user 2>/dev/null | tr -d '\r' | awk -F': ' 'tolower($1)=="x-oauth-scopes"{print $2}')"
if [[ -n "$scopes" && "$scopes" != *workflow* ]]; then
    echo "Adding the 'workflow' scope to the gh token..."
    gh auth refresh -h github.com -s workflow
fi

git rev-parse --is-inside-work-tree >/dev/null 2>&1 || die "run this inside the oxitone git repository"
[[ "$(git branch --show-current)" == "main" ]] || die "check out the main branch first"
[[ -z "$(git status --porcelain)" ]] || die "commit or stash local changes first"
git remote get-url origin >/dev/null 2>&1 && die "a remote named 'origin' already exists"
gh repo view "$FULL" >/dev/null 2>&1 && die "$FULL already exists"

# Let git use gh's credentials for HTTPS pushes.
gh auth setup-git

echo "Creating $FULL and pushing main..."
gh repo create "$FULL" --public --description "$DESCRIPTION" \
    --disable-wiki --source . --remote origin --push

echo "Configuring repository options..."
topic_args=()
for t in "${TOPICS[@]}"; do topic_args+=(--add-topic "$t"); done
gh repo edit "$FULL" \
    --enable-issues \
    --enable-projects=false \
    --enable-squash-merge \
    --enable-rebase-merge \
    --enable-merge-commit=false \
    --delete-branch-on-merge \
    --allow-update-branch \
    "${topic_args[@]}"

echo "Enabling security features..."
gh api -X PUT "repos/$FULL/vulnerability-alerts" --silent
gh api -X PUT "repos/$FULL/automated-security-fixes" --silent
gh api -X PATCH "repos/$FULL" --silent --input - <<'JSON'
{
  "security_and_analysis": {
    "secret_scanning": { "status": "enabled" },
    "secret_scanning_push_protection": { "status": "enabled" }
  }
}
JSON

echo "Restricting the default GitHub Actions token to read-only..."
gh api -X PUT "repos/$FULL/actions/permissions/workflow" --silent \
    -f default_workflow_permissions=read \
    -F can_approve_pull_request_reviews=false

echo "Protecting main..."
gh api -X PUT "repos/$FULL/branches/main/protection" --silent --input - <<JSON
{
  "required_status_checks": { "strict": false, "contexts": ["$CI_CHECK"] },
  "enforce_admins": false,
  "required_pull_request_reviews": null,
  "restrictions": null,
  "required_linear_history": true,
  "allow_force_pushes": false,
  "allow_deletions": false,
  "required_conversation_resolution": true
}
JSON

echo
echo "Done: https://github.com/$FULL"
if ! grep -q "github.com/$FULL\"" Cargo.toml; then
    echo "Note: Cargo.toml still has a placeholder repository URL; set it to https://github.com/$FULL"
fi
