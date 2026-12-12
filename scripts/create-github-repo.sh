#!/usr/bin/env bash
# Creates an empty public GitHub repository with a small, safe set of
# settings for working through commits and PRs. The history is pushed later,
# for example by the Claude GitHub app once the repository has been added
# to it.
#
# A ruleset protects the default branch, and applies even before the branch
# exists:
#   - no deletion, no force-push, linear history
#   - the given CI check must pass for updates; creating the branch (the
#     first push) is exempt
#   - repository admins may bypass it
# There are no required reviews (a solo maintainer cannot approve their own
# PRs), no sign-off/DCO and no changelog checks.

set -euo pipefail

usage() {
    cat <<'EOF'
Usage: create-github-repo.sh -n NAME -d DESCRIPTION [options]

Required:
  -n, --name NAME             repository name
  -d, --description TEXT      repository description

Options:
  -t, --topics LIST           comma-separated topics, e.g. rust,audio,linux
  -o, --owner OWNER           user or organisation (default: the gh user)
  -c, --ci-check NAME         status check required on the default branch
                              (default: check; pass "" to require none)
  -h, --help                  show this help

Example:
  ./create-github-repo.sh -n oxitone \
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
if gh repo view "$FULL" >/dev/null 2>&1; then die "$FULL already exists"; fi

echo "Creating $FULL..."
gh repo create "$FULL" --public --description "$DESCRIPTION" --disable-wiki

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

echo "Protecting the default branch..."
status_check_rule=""
if [[ -n "$CI_CHECK" ]]; then
    status_check_rule=",
    {
      \"type\": \"required_status_checks\",
      \"parameters\": {
        \"strict_required_status_checks_policy\": false,
        \"do_not_enforce_on_create\": true,
        \"required_status_checks\": [{ \"context\": \"$CI_CHECK\" }]
      }
    }"
fi
gh api -X POST "repos/$FULL/rulesets" --silent --input - <<JSON
{
  "name": "Protect default branch",
  "target": "branch",
  "enforcement": "active",
  "bypass_actors": [
    { "actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "always" }
  ],
  "conditions": { "ref_name": { "include": ["~DEFAULT_BRANCH"], "exclude": [] } },
  "rules": [
    { "type": "deletion" },
    { "type": "non_fast_forward" },
    { "type": "required_linear_history" }$status_check_rule
  ]
}
JSON

echo
echo "Done: https://github.com/$FULL"
echo "Next: give the Claude GitHub app access to $FULL, then add it to your repositories in Claude."
