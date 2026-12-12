#!/usr/bin/env bash
# Creates a public GitHub repository (or updates an existing one with
# --existing) with a small, safe set of settings for this workflow:
#
#   feature branches  branched from the work branch, merged back into it by
#                     PR (squash or rebase)
#   work branch       default: develop; the default branch, so PRs target it
#   release branch    default: main; changes only through a PR from the work
#                     branch, merged with a merge commit, and is where
#                     releases are built
#   release tags      v*, created by the release workflow
#
# Rulesets name their branches explicitly, so they apply before the branches
# exist, and the script can be re-run safely (rulesets are updated by name):
#   work branch     no deletion, no force-push, linear history (so no merge
#                   commits); admins may bypass
#   release branch  no deletion, no force-push, PRs only, merge commits only
#                   (squash or rebase would rewrite the work branch's
#                   commits, so later release PRs would replay them); no
#                   bypass for anyone
#   release tags    cannot be deleted or moved; admins may bypass
#   with -c         the CI check must pass on both branches (creating a
#                   branch is exempt)
# GitHub Pages is enabled for deployment from workflows, and its environment
# accepts deployments from the release branch only.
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
    --enable-merge-commit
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

# Rule fragments (JSON) for the rulesets below.
ci_rule=""
if [[ -n "$CI_CHECK" ]]; then
    ci_rule=", { \"type\": \"required_status_checks\", \"parameters\": {
        \"strict_required_status_checks_policy\": false,
        \"do_not_enforce_on_create\": true,
        \"required_status_checks\": [{ \"context\": \"$CI_CHECK\" }] } }"
fi
merge_prs_only='{ "type": "pull_request", "parameters": {
    "required_approving_review_count": 0,
    "dismiss_stale_reviews_on_push": false,
    "require_code_owner_review": false,
    "require_last_push_approval": false,
    "required_review_thread_resolution": false,
    "allowed_merge_methods": ["merge"] } }'
admin_bypass='[{ "actor_id": 5, "actor_type": "RepositoryRole", "bypass_mode": "always" }]'

# Creates the named ruleset, or updates it if it exists.
# Arguments: name, target (branch|tag), ref pattern, bypass actors, rules.
apply_ruleset() {
    local name="$1" target="$2" ref="$3" bypass="$4" rules="$5" id
    id="$(gh api "repos/$FULL/rulesets" --jq ".[] | select(.name == \"$name\") | .id")"
    local method=POST path="repos/$FULL/rulesets"
    [[ -n "$id" ]] && method=PUT path="repos/$FULL/rulesets/$id"
    gh api -X "$method" "$path" --silent --input - <<JSON
{
  "name": "$name",
  "target": "$target",
  "enforcement": "active",
  "bypass_actors": $bypass,
  "conditions": { "ref_name": { "include": ["$ref"], "exclude": [] } },
  "rules": [ $rules ]
}
JSON
}

echo "Protecting $WORK, $RELEASE and release tags..."
apply_ruleset "Protect $WORK" branch "refs/heads/$WORK" "$admin_bypass" \
    "{ \"type\": \"deletion\" }, { \"type\": \"non_fast_forward\" },
     { \"type\": \"required_linear_history\" }$ci_rule"
apply_ruleset "Protect $RELEASE" branch "refs/heads/$RELEASE" "[]" \
    "{ \"type\": \"deletion\" }, { \"type\": \"non_fast_forward\" }, $merge_prs_only$ci_rule"
apply_ruleset "Protect release tags" tag "refs/tags/v*" "$admin_bypass" \
    '{ "type": "deletion" }, { "type": "update" }'

echo "Enabling GitHub Pages (deployed by workflows from $RELEASE)..."
if gh api "repos/$FULL/pages" --silent >/dev/null 2>&1; then
    gh api -X PUT "repos/$FULL/pages" --silent -f build_type=workflow
else
    gh api -X POST "repos/$FULL/pages" --silent -f build_type=workflow
fi
gh api -X PUT "repos/$FULL/environments/github-pages" --silent --input - <<'JSON'
{ "deployment_branch_policy": { "protected_branches": false, "custom_branch_policies": true } }
JSON
policies="$(gh api "repos/$FULL/environments/github-pages/deployment-branch-policies" \
    --jq '.branch_policies[].name')"
if ! grep -qx "$RELEASE" <<< "$policies"; then
    gh api -X POST "repos/$FULL/environments/github-pages/deployment-branch-policies" \
        --silent -f name="$RELEASE" -f type=branch
fi

if gh api "repos/$FULL/branches/$WORK" --silent >/dev/null 2>&1; then
    gh repo edit "$FULL" --default-branch "$WORK"
    default_note="$WORK is the default branch."
else
    default_note="Push $WORK first: the first branch pushed becomes the default."
fi

echo
echo "Done: https://github.com/$FULL"
echo "$default_note"
echo "Release by merging a PR from $WORK into $RELEASE (merge commit), then run the release workflow on $RELEASE."
echo "Give the Claude GitHub app access to $FULL, then add it to your repositories in Claude."
