#!/usr/bin/env bash
# Creates a public GitHub repository from the current local repository,
# pushes its history and applies a small, safe set of settings for working
# with commits and PRs.
#
# Branch protection on the default branch requires only the given CI check
# to pass before a PR can be merged. There are no required reviews (a solo
# maintainer cannot approve their own PRs), no sign-off/DCO and no changelog
# checks. Admins may still push to the default branch directly.

set -euo pipefail

usage() {
    cat <<'EOF'
Usage: create-github-repo.sh -n NAME -d DESCRIPTION [options]

Run from the root of the local git repository to publish.

Required:
  -n, --name NAME             repository name
  -d, --description TEXT      repository description

Options:
  -t, --topics LIST           comma-separated topics, e.g. rust,audio,linux
  -o, --owner OWNER           user or organisation (default: the gh user)
  -c, --ci-check NAME         status check required before merging
                              (default: check; pass "" to require none)
  -h, --help                  show this help

Example:
  scripts/create-github-repo.sh -n oxitone \
    -d "Performance-focused equalizer for PipeWire, written in Rust" \
    -t rust,pipewire,equalizer,audio,linux,slint
EOF
}

die() { echo "error: $*" >&2; exit 1; }

NAME="" DESCRIPTION="" TOPICS="" OWNER="" CI_CHECK="check"
while [[ $# -gt 0 ]]; do
    case "$1" in
        -n|--name) NAME="${2-}"; shift 2 ;;
        -d|--description) DESCRIPTION="${2-}"; shift 2 ;;
        -t|--topics) TOPICS="${2-}"; shift 2 ;;
        -o|--owner) OWNER="${2-}"; shift 2 ;;
        -c|--ci-check) CI_CHECK="${2-}"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; die "unknown argument: $1" ;;
    esac
done
[[ -n "$NAME" ]] || { usage >&2; die "--name is required"; }
[[ -n "$DESCRIPTION" ]] || { usage >&2; die "--description is required"; }

command -v gh >/dev/null || die "gh is not installed"
gh auth status >/dev/null 2>&1 || die "not logged in; run: gh auth login"

OWNER="${OWNER:-$(gh api user --jq .login)}"
FULL="$OWNER/$NAME"

# Classic OAuth tokens need the 'workflow' scope to push .github/workflows.
scopes="$(gh api -i user 2>/dev/null | tr -d '\r' | awk -F': ' 'tolower($1)=="x-oauth-scopes"{print $2}')"
if [[ -n "$scopes" && "$scopes" != *workflow* ]]; then
    echo "Adding the 'workflow' scope to the gh token..."
    gh auth refresh -h github.com -s workflow
fi

git rev-parse --is-inside-work-tree >/dev/null 2>&1 || die "run this inside a git repository"
BRANCH="$(git branch --show-current)"
[[ -n "$BRANCH" ]] || die "check out the branch to publish first"
[[ -z "$(git status --porcelain)" ]] || die "commit or stash local changes first"
if git remote get-url origin >/dev/null 2>&1; then die "a remote named 'origin' already exists"; fi
if gh repo view "$FULL" >/dev/null 2>&1; then die "$FULL already exists"; fi

# Let git use gh's credentials for HTTPS pushes.
gh auth setup-git

echo "Creating $FULL and pushing $BRANCH..."
gh repo create "$FULL" --public --description "$DESCRIPTION" \
    --disable-wiki --source . --remote origin --push

echo "Configuring repository options..."
edit_args=(
    --enable-issues
    --enable-projects=false
    --enable-squash-merge
    --enable-rebase-merge
    --enable-merge-commit=false
    --delete-branch-on-merge
    --allow-update-branch
)
IFS=',' read -ra topic_list <<< "$TOPICS"
for topic in "${topic_list[@]}"; do
    topic="$(echo "$topic" | tr -d '[:space:]')"
    [[ -n "$topic" ]] && edit_args+=(--add-topic "$topic")
done
gh repo edit "$FULL" "${edit_args[@]}"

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

echo "Protecting $BRANCH..."
if [[ -n "$CI_CHECK" ]]; then
    status_checks="{ \"strict\": false, \"contexts\": [\"$CI_CHECK\"] }"
else
    status_checks="null"
fi
gh api -X PUT "repos/$FULL/branches/$BRANCH/protection" --silent --input - <<JSON
{
  "required_status_checks": $status_checks,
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
