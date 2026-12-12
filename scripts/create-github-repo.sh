#!/usr/bin/env bash
# Creates a public GitHub repository (or updates an existing one with
# --existing) with a small, safe set of settings for a two-branch workflow:
#
#   work branch (default: develop)   day-to-day commits and PRs; the default
#                                    branch, so PRs target it
#   release branch (default: main)   releases only; moves by fast-forwarding
#                                    to tested work-branch commits:
#                                    git push origin develop:main
#
# Rulesets name the branches explicitly, so they apply before the branches
# exist and the script can be re-run safely (rulesets are updated by name):
#   both branches   no deletion, no force-push; with -c, the CI check must
#                   have passed (creating the branch is exempt)
#   work branch     linear history; repository admins may bypass the rules
#   release branch  no bypass for anyone, so only commits that passed CI on
#                   the work branch can reach it
# There are no required reviews (a solo maintainer cannot approve their own
# PRs), no sign-off/DCO and no changelog checks.

set -euo pipefail

usage() {
    cat <<'EOF'
Usage: create-github-repo.sh -n NAME -d DESCRIPTION [options]
       create-github-repo.sh -n NAME --existing [options]

Required:
  -n, --name NAME             repository name
  -d, --description TEXT      repository description (optional with --existing)

Options:
  -t, --topics LIST           comma-separated topics, e.g. rust,audio,linux
  -o, --owner OWNER           user or organisation (default: the gh user)
  -c, --ci-check NAME         status check (CI job name) required on both
                              branches (default: none)
  -w, --work-branch NAME      branch for day-to-day work (default: develop)
  -r, --release-branch NAME   branch for releases (default: main)
      --existing              apply the settings to an existing repository
  -h, --help                  show this help

Example:
  ./create-github-repo.sh -n oxitone \
    -d "Performance-focused equalizer for PipeWire, written in Rust" \
    -t rust,pipewire,equalizer,audio,linux,slint -c check
EOF
}

die() { echo "error: $*" >&2; exit 1; }

NAME="" DESCRIPTION="" TOPICS="" OWNER="" CI_CHECK=""
WORK="develop" RELEASE="main" EXISTING=false
while [[ $# -gt 0 ]]; do
    case "$1" in
        -n|--name) NAME="${2-}"; shift 2 ;;
        -d|--description) DESCRIPTION="${2-}"; shift 2 ;;
        -t|--topics) TOPICS="${2-}"; shift 2 ;;
        -o|--owner) OWNER="${2-}"; shift 2 ;;
        -c|--ci-check) CI_CHECK="${2-}"; shift 2 ;;
        -w|--work-branch) WORK="${2-}"; shift 2 ;;
        -r|--release-branch) RELEASE="${2-}"; shift 2 ;;
        --existing) EXISTING=true; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; die "unknown argument: $1" ;;
    esac
done
[[ -n "$NAME" ]] || { usage >&2; die "--name is required"; }
[[ -n "$DESCRIPTION" || "$EXISTING" == true ]] || { usage >&2; die "--description is required"; }
[[ -n "$WORK" && -n "$RELEASE" && "$WORK" != "$RELEASE" ]] ||
    die "work and release branches must be different, non-empty names"

command -v gh >/dev/null || die "gh is not installed"
gh auth status >/dev/null 2>&1 || die "not logged in; run: gh auth login"

OWNER="${OWNER:-$(gh api user --jq .login)}"
FULL="$OWNER/$NAME"

if [[ "$EXISTING" == true ]]; then
    gh repo view "$FULL" >/dev/null 2>&1 || die "$FULL does not exist"
else
    if gh repo view "$FULL" >/dev/null 2>&1; then die "$FULL already exists (use --existing)"; fi
    echo "Creating $FULL..."
    gh repo create "$FULL" --public --description "$DESCRIPTION" --disable-wiki
fi

echo "Configuring repository options..."
edit_args=(
    --enable-issues
    --enable-wiki=false
    --enable-projects=false
    --enable-squash-merge
    --enable-rebase-merge
    --enable-merge-commit=false
    --delete-branch-on-merge
    --allow-update-branch
)
[[ -n "$DESCRIPTION" ]] && edit_args+=(--description "$DESCRIPTION")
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

# Prints a ruleset for one branch. $2: "admin" lets admins bypass it;
# $3: "linear" requires linear history.
ruleset_json() {
    local branch="$1" bypass="$2" linear="$3" rules bypass_actors="[]"
    rules='{ "type": "deletion" }, { "type": "non_fast_forward" }'
    [[ "$linear" == linear ]] && rules+=', { "type": "required_linear_history" }'
    if [[ -n "$CI_CHECK" ]]; then
        rules+=", { \"type\": \"required_status_checks\", \"parameters\": {
            \"strict_required_status_checks_policy\": false,
            \"do_not_enforce_on_create\": true,
            \"required_status_checks\": [{ \"context\": \"$CI_CHECK\" }] } }"
    fi
    if [[ "$bypass" == admin ]]; then
        bypass_actors='[{ "actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "always" }]'
    fi
    cat <<JSON
{
  "name": "Protect $branch",
  "target": "branch",
  "enforcement": "active",
  "bypass_actors": $bypass_actors,
  "conditions": { "ref_name": { "include": ["refs/heads/$branch"], "exclude": [] } },
  "rules": [ $rules ]
}
JSON
}

# Creates the ruleset "Protect <branch>", or updates it if it exists.
apply_ruleset() {
    local branch="$1" id
    id="$(gh api "repos/$FULL/rulesets" --jq ".[] | select(.name == \"Protect $branch\") | .id")"
    if [[ -n "$id" ]]; then
        ruleset_json "$@" | gh api -X PUT "repos/$FULL/rulesets/$id" --silent --input -
    else
        ruleset_json "$@" | gh api -X POST "repos/$FULL/rulesets" --silent --input -
    fi
}

echo "Protecting $WORK and $RELEASE..."
apply_ruleset "$WORK" admin linear
apply_ruleset "$RELEASE" none any

if gh api "repos/$FULL/branches/$WORK" --silent >/dev/null 2>&1; then
    gh repo edit "$FULL" --default-branch "$WORK"
    default_note="$WORK is the default branch."
else
    default_note="Push $WORK first: the first branch pushed becomes the default."
fi

echo
echo "Done: https://github.com/$FULL"
echo "$default_note"
echo "Release by fast-forwarding: git push origin $WORK:$RELEASE"
echo "Give the Claude GitHub app access to $FULL, then add it to your repositories in Claude."
