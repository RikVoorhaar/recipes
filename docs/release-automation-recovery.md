# Release automation: verification and recovery

[Setup checklist](release-automation.md)

This reference covers both the installed legacy helper and the app-owned backup
and v3 deploy transition. Identify the installed helper and workflow mode before
acting; they are not interchangeable. The v3 cutover is not yet verified end
to end: follow the [transition procedure](app-backup-transition.md), including
its stop conditions, rather than switching modes during recovery.
The legacy source is `deploy/bin/recipes-ops` (`backup` and `deploy`); the
current deploy source is `deploy/bin/recipes-ops-next` (`check` and `deploy-v3`).
Both are installed at `/usr/local/libexec/recipes-ops` at different stages, so
the installed path alone does not identify the version.

## Verification and recovery

For the legacy setup:

Use a separate test host and a separate test data repository or deliberately
plan the first production release. The helper fixes the repository and branch
in its trusted source; for development, independently review a separate test
copy with `REMOTE` and/or `BACKUP_BRANCH` changed. Pre-create a dedicated
non-main branch and verify the destination before testing; never install the
test copy over the production helper or run it against the real book. Branch
names cannot be supplied through SSH or the environment. The helper never
force-pushes. Use a SQLite backup API snapshot and a matching content-directory
copy for an isolated test; stop all writers while capturing both, as described
in [operations](operations.md). Run `python3 -m unittest discover -s tests -p 'ops_release_test.py'
-v` and `make ci` locally. The local test uses a temporary Git repository and
mock Docker, not a VPS or GitHub. Test forced-key restrictions with invalid
commands and each other key's command, a failed export/push, a no-change
backup, a changed export, lock contention, a failed healthcheck, and a release
from the isolated setup before trusting production. Trigger the backup
workflow manually after provisioning; confirm the private repository's
the configured branch's `book/current` and external monitor, without publishing its contents.

For v3 verification, use the isolated tests and cutover checks in the
[transition procedure](app-backup-transition.md#isolated-test). The app-owned
backup runs in GitHub Actions, not in the host helper.

Nightly scheduling is GitHub-hosted at 02:23 UTC. Configure the external
missed-run monitor with a grace period allowing GitHub delays (for example 48
hours), and alerts to an operator. GitHub may disable schedules after 60 days
of public-repository inactivity; inspect the Actions workflow, re-enable the
schedule if disabled, run a manual backup, and investigate any alert. The
success ping occurs only after a successful backup, including the verified
no-change case; ping failures also fail the workflow. Legacy backups run over
SSH; v3 backups use the app endpoint and ping only for the production data branch.

In legacy mode the shared host flock serializes nightly backup and deploy.
In v3, GitHub concurrency serializes backup and deploy jobs, while a host-side
locked check fences an earlier deploy; the v3 helper does not perform backup.
For both helpers, each spawned client
inherits the locked descriptor and runs in a separate session, so losing or
killing the SSH-side parent does not release the lock while that client remains
alive. A pending deployment blocks legacy backups and v3's pre-backup host check
until explicitly recovered; the missed-run monitor will therefore alert. A failed pre-deploy
backup or pull leaves the service and persistent selection untouched. Before
replacement, automation writes `deploy-pending.json` and atomically blanks
`RECIPES_IMAGE` in `/etc/recipes/.env`. It invokes Compose with the candidate
only in its own environment, and writes the new persistent selection only after
`up --wait` succeeds. If replacement, health, persistence, or the process
fails, the container may be new or unhealthy and the pending marker remains.
Usually the selection is blank, so ordinary Compose commands fail instead of
silently recreating the previous version; a crash after writing the healthy
selection but before removing the marker can leave the new selection present.
In either case subsequent automated deploys refuse to run until recovery. Never
override `RECIPES_IMAGE` in your shell to bypass the blank selection.
If there is no pending marker, a failed backup or pull did not begin
replacement: inspect the private diagnostics and fix the cause. In normal
operation, rerun the failed release job in GitHub Actions; during cutover,
keep writes and automation stopped and follow the transition procedure. Do not
change the selected image merely to clear such a failure.

To recover, use a separate administrator login, **not** the restricted SSH
keys. Disable the GitHub automation variable and take the same lock (the
following opens a root shell holding it until `exit`):

```sh
sudo flock /var/lib/recipes/operations.lock /bin/bash
cd /etc/recipes
unset RECIPES_IMAGE RECIPES_DATABASE_PATH RECIPES_CONTENT_DIR COMPOSE_FILE COMPOSE_ENV_FILES COMPOSE_PROJECT_NAME
cat /var/lib/recipes/deploy-pending.json
docker inspect --format '{{.Config.Image}} {{.State.Status}} {{if .State.Health}}{{.State.Health.Status}}{{end}}' recipes
tail -n 100 /var/lib/recipes/operations.log
```

The pending file contains the previous and candidate digests, not credentials.
Acquiring the lock only establishes that the original lock-holding client has
exited; Docker's daemon can continue an already accepted request after a
client exits, and a detached Compose/plugin descendant may also outlive its
parent. Before issuing any recovery command or clearing the marker, inspect
running Compose clients (`ps -eo pid,ppid,pgid,args | grep '[d]ocker.*compose'`)
and the recipes container's state, and investigate any remaining daemon work
using the host's Docker service logs and events. Wait until the operator has
established that the previous operation has finished and the service state is
stable. There is no general daemon-side completion guarantee from the flock or
from a single `docker inspect`; if uncertain, retain the marker and do not
resume automation or start another operation.

Privately inspect container logs (`docker logs --tail 100 recipes`) and the
root-only `operations.log` as needed; do not paste them into Actions, issues or
chat. The deploy-v3 helper records a fixed stage and `category=failed`; it does
not classify the underlying error. The legacy helper records timestamped fixed
stage/category/status labels, not raw Git/Docker output. Legacy examples:
`git-clone host-key` means verify
`/etc/recipes/github_known_hosts`, `git-clone authentication` means check the
scoped key, `git-push git-conflict` means inspect the remote branch, and
`docker-compose health` means inspect the container. `command-failed` means
check host service/network/container logs; `state-write io-error` means check
disk space and root-owned file permissions. Missing logs can indicate a
permissions or full-disk problem.

In legacy mode, a failed `docker exec ... export` also writes up to 8 KiB of its stderr to
`/var/lib/recipes/export-failure.log`, root-owned mode 600. The script redacts
common credential-bearing lines, URLs and identifiers, but **redaction is not
complete**: this file can contain private paths, recipe data or secrets. Inspect
it only through the root administrator channel (`sudo cat
/var/lib/recipes/export-failure.log`), never in Actions, issues or chat. Each
failure replaces the previous file; a successful export deletes it, and an
operation removes it if it is at least 24 hours old. This is not a timer: if no
operation runs, it can remain longer. Delete it promptly after investigation
and ensure the host's root-only log retention policy removes it within 24 hours
even when automation is idle. The regular `operations.log` contains only the
fixed labels described above; neither file is sent back through SSH.

Decide explicitly whether the candidate or a previously successful image is
compatible with the **current** database; schema migrations are **not** rolled
back atomically with the image. If uncertain, stop and restore into a separate
fresh database using [operations](operations.md#readable-book-export-and-import);
preserve tokens/drafts separately. Do not automatically fall back. As root,
edit only the `RECIPES_IMAGE=` line of `/etc/recipes/.env` to the selected
verified full digest from the pending file or the root-only
`last-successful-image` / `previous-successful-image` files. Preserve all data
path and secret lines, and ensure root ownership and mode 600. Then, still
holding the lock:

```sh
docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml config --quiet
docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml up -d --no-deps --wait --wait-timeout 180 recipes
docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml config --images > /var/lib/recipes/last-successful-image
chmod 600 /var/lib/recipes/last-successful-image
```

If any command fails, keep the marker and investigate. Validate the effective
data paths and mounts using the secret-safe command in
[operations](operations.md#readable-book-export-and-import), then check health,
book and tokens. Only after successful verification remove
`/var/lib/recipes/deploy-pending.json` and exit the lock shell. In normal
operation, re-enable automation after resolving the cause. During cutover,
keep automation and writes stopped and return to the transition procedure;
enable them only at the specified steps after their checks pass. Never delete
data or force-push to recover a failed deployment.

### Intentional rollback without a pending marker

Publishing an older release will not perform a rollback. Disable automation,
stop writes, take the administrator lock above, and establish that no prior
Compose client or daemon operation remains active as described above. Confirm
that there is no pending marker; if one exists, use the recovery procedure
instead. Preserve a verified current backup and separately preserve tokens and
drafts. Choose a verified full image digest from the root-owned successful-image
records or a trusted release record, and check its compatibility with the
**current** database and backup format. Restoring an older image does not undo
migrations; if compatibility is uncertain, stop and investigate using a separate
restored database.

Still holding the lock, change only `RECIPES_IMAGE` in `/etc/recipes/.env`,
then run the Compose validation, `up --wait`, and successful-image recording
commands above. Verify the effective mounts, health, book and tokens before
resuming writes. If anything fails, keep automation and writes stopped and
investigate; there is no marker to block automation for this manual operation.
Record the selected digest and incident privately. Before re-enabling
automation, account for queued or approval-blocked release jobs: a rerun or
newer eligible release can redeploy the higher version. Do not delete release
records or downgrade the helper to work around ordering.

Legacy backups clone the configured branch (production defaults to `main`), export a checked managed tree and push only changes
under `book/current`. A concurrent external Git writer can cause a failed push;
investigate and retry, never force-push. Metadata-only timestamp or app-version
changes do not create commits. Keep the repository private: book exports are
sensitive. Workflows and host scripts suppress book and command output, but
operators must also avoid sharing private logs and data.

In v3, the workflow fetches an app-owned archive and applies it to a disposable
data checkout using an ownership index. See the
[transition procedure](app-backup-transition.md) for verification and failure
handling; do not run the legacy host backup or enable the old workflow with the
v3 helper installed.

### Legacy helper only: book format 2

The private operations log records `backup started`, `backup up-to-date`, or
`backup pushed`. Manifest validation failures identify `manifest-export`,
`manifest-remote`, or `manifest-assembled`; `unsupported-version` and
`invalid-files-type` distinguish the two causes of `unsupported-manifest`
without recording private manifest values. These labels require the updated
helper and do not diagnose failures from an older installed copy retroactively.

Before deploying a release that exports book format 2 **in legacy mode, outside
the v3 cutover**, update the installed host helper from a trusted checkout that
supports both formats. On the VPS, from that checkout's root, run the following
only after confirming the legacy helper is still in use:

```sh
sudo flock /var/lib/recipes/operations.lock \
  install -o root -g root -m 755 deploy/bin/recipes-ops /usr/local/libexec/recipes-ops
```

Never install the legacy helper after the deploy-v3 helper has been installed,
including during cutover recovery or as a format upgrade. If the legacy backup
fails during cutover, stop and follow the transition procedure's stop conditions;
do not switch helpers or modes as a recovery shortcut.

Run **Backup book** once against the old release before publishing the new
release, and again after deployment to verify format 2. A rollback to an
app that exports format 1 after the Git book has upgraded will refuse to
overwrite its format-2 backup, by design. Preserve that backup; use a
format-2-capable release to resume automated backup and deploy.

The same rule applies to format 3: update the trusted host helper to one that
accepts format 3 before deploying a format-3 exporter. Once the remote book is
format 3, older exporters cannot overwrite it. An already installed older
helper continues to reject format 3 until an operator explicitly updates it;
merging this change alone does not repair the host.

## Maintainer: manifest format changes

The app's `CURRENT_FORMAT_VERSION` in `recipe-app/src/book_archive.rs` and the
separately installed `deploy/bin/recipes-ops` manifest validator are a release
contract. **Every exporter format bump requires a host-helper compatibility
review and, when needed, a helper update and explicit host installation.** The
helper validates both the fresh export and the existing remote book. It must
accept the new format and all older formats needed to read the existing backup,
while retaining checksum, path, symlink, and downgrade protections. Review any
changed manifest shape and managed paths, not just the version number.

For each bump:

1. Update the helper and its validation and downgrade tests in the same change.
   The Python compatibility test ties the exporter's current format constant to
   the checked-in helper; `make ci` runs it. It cannot verify an installed host
   helper, full format semantics, or a separately deployed application version.
2. Document the rollout and rollback constraints. Review and merge the helper
   change, then use an administrator login to install it from a trusted checkout
   under the shared lock, as above. **Merging, building, publishing, or deploying
   an application image does not install or update the host helper.**
3. Before releasing an exporter using the new format, verify a backup using the
   newly installed helper and the currently running old exporter. Then deploy
   the new image and verify its backup and monitor privately. If the new image
   is already running and its pre-deploy backup fails, update the helper first;
   investigate and verify backup before attempting another deployment.
4. Once the remote book is upgraded, an older exporter is blocked from replacing
   it. Keep the newer-format backup and use a compatible exporter for backups;
   do not bypass the guard or force-push during rollback.
