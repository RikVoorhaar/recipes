# Deployment ordering

After the v3 host cutover described below, the release workflow deploys only the highest numeric `vMAJOR.MINOR.PATCH`
version among all currently published, non-draft, non-prerelease releases.
Other tags are not deployment candidates. This policy is independent of release
publication time, GitHub's "latest" designation, and commit dates or ancestry:
two releases on the same commit are still ordered by version. Publish stable
versions monotonically; publishing an older version does not roll back production.
For an intentional rollback, follow the operator recovery procedure instead.

The check runs inside the serialized deployment job, before backup and deployment.
It fetches every release page and fails closed on API errors or if the triggering
release is absent or no longer eligible. A newly published release after the
check may still wait for the in-progress deployment; its own job then checks
again. Deleting a higher release changes the eligible maximum, so do not delete
releases to bypass this policy.

The workflow is taken from the released commit. Earlier commits, including
`2333f7b` and `a72081e`, can invoke `deploy-v2` without this check (with
different argument formats). The policy therefore
requires the reviewed `deploy-v3` host helper and forced command from this
change; the old v2 and legacy helpers **do not enforce it**. Disable automation,
wait for in-flight work to finish, inspect recovery state, and install both
`deploy/bin/recipes-ops-next` and `deploy/bin/recipes-ssh-next` as described in
the [transition procedure](app-backup-transition.md), updating sudo grants to
v3 and removing v2 and legacy grants before re-enabling automation. Verify both
old commands are rejected and a reviewed v3 release succeeds. Do not reinstall
an older helper. Until this cutover is complete, do not publish older releases.
The host rejects older protocols, not older version numbers: the v3 workflow's
API check remains essential, and v3 must not be used by unreviewed workflows.

GitHub concurrency is not a durable queue: a newer pending job can replace an
earlier pending job. Monitor release Actions and the production digest after
every publication, including cancelled, skipped, pending, or approval-blocked
jobs; the backup missed-run monitor does not prove a release deployed. If the
highest release was displaced or failed, investigate and rerun its job after
the blocking work completes. A later successful backup is not deployment proof.
