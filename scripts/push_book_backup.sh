#!/usr/bin/env bash
set -euo pipefail
: "${BRANCH:?missing data branch}"
git check-ref-format --branch "$BRANCH" >/dev/null
git add -f -A -- book/current
if git diff --cached --quiet; then
  local_head=$(git rev-parse HEAD)
  if ! remote_head=$(git ls-remote --exit-code origin "refs/heads/$BRANCH" | cut -f1); then
    echo '::error::Cannot verify data branch head' >&2
    exit 1
  fi
  if [ "$local_head" != "$remote_head" ]; then
    echo '::error::Data branch changed during no-change backup' >&2
    exit 1
  fi
  echo 'Backup unchanged; remote head verified'
else
  git -c user.name='recipes backup' -c user.email='recipes-backup@localhost' commit -m 'Update book backup'
  if ! git push origin "HEAD:refs/heads/$BRANCH"; then
    echo '::error::Backup push failed; check for concurrent updates and retry' >&2
    exit 1
  fi
fi
