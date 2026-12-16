# App-owned backup transition (not yet production-ready)

With `RECIPES_APP_BACKUP_ENABLED` unset, the workflows continue using the
installed legacy helper. After cutover, setting it to `true` selects the app
endpoint and the new deploy protocol. Mismatched helper and workflow versions
reject each other's deploy commands. The cutover is not yet verified end to
end; do not enable the new mode based on this draft alone.

The owner has authorized a one-time operator-assisted cutover; routine releases
and export-format changes must not require further host commands. No host
changes are performed by this branch. Before cutover, the replacement deploy
helper and serialized production workflow still need to be tested together.
In particular, the currently installed helper always invokes
its own backup before deploying and cannot update itself or configure the
endpoint token through the restricted SSH interface.

## Required cutover sequence

1. Disable automation by unsetting `RECIPES_AUTOMATION_ENABLED` or setting it
   to a value other than `true`; stop new releases and recipe writes. Wait for
   all running or pending backup and deploy jobs to finish and inspect host
   recovery state before proceeding.
   Run the final existing host backup against the running old app:

   ```sh
   sudo /usr/local/libexec/recipes-ops backup
   ```

   Independently verify the resulting private `recipes-data` commit and
   readable files. Keep writes and automation stopped through bootstrap. If the legacy
   helper cannot back up the running format, stop and repair that first; do not
   treat an endpoint that does not yet exist as a backup.
2. Provision a dedicated random `APP__BACKUP_TOKEN` in the server Compose
   `.env` and the identical value as GitHub environment secret
   `RECIPES_BACKUP_TOKEN`. Store an appropriately scoped private-data-repo
   credential in `RECIPES_DATA_TOKEN`. Generate and transfer the secret through
   a protected channel; do not place it in shell history or logs. Recover it
   later from the protected server `.env`, not SQLite. MCP tokens are separate.
3. Merge the reviewed implementation to `main` while
   `RECIPES_AUTOMATION_ENABLED` is unset or not `true`. Confirm no prior
   backup or deploy jobs are running or pending; disabling the variable does not
   cancel a job that already started. Do not publish any other releases during
   the cutover. Publish a stable release of that merge commit to build the
   endpoint-capable image: CI and image publication still run, but the deploy
   job must be skipped. Wait for both jobs to succeed and independently verify
   the published digest and commit. A prerelease does not build this image.

   Bootstrap that image using the **old** helper after the
   verified backup. It repeats its mandatory legacy backup immediately before
   replacing the app. Set `DIGEST` to the independently verified immutable
   endpoint-capable image digest, then run:

   ```sh
   sudo /usr/local/libexec/recipes-ops deploy "$DIGEST"
   ```

   If it fails, stop and follow the existing recovery procedure; never bypass
   its backup failure. Confirm `/etc/recipes/docker-compose.yml` passes the
   `.env` value into the container (the reference uses `env_file: .env`).
   Verify health and an authenticated archive before
   proceeding. Do not install the new helper before this bootstrap.
4. With all book writes and automation stopped, initialize ownership in a
   fresh private-data checkout. The migration verifies every checksum in the
   existing legacy manifest, and indexes only those files and the manifest;
   unrelated files are not adopted. From a trusted checkout of this repository:

   ```sh
   git clone --branch main --single-branch git@github.com:RikVoorhaar/recipes-data.git /secure/recipes-data-cutover
   python3 scripts/migrate_backup_index.py /secure/recipes-data-cutover
   git -C /secure/recipes-data-cutover status --short
   git diff --no-index /dev/null /secure/recipes-data-cutover/book/current/.backup-files.json
   ```

   The last command prints the index and normally exits with status 1 because
   the files differ. Verify it names exactly the manifest and the legacy
   manifest's verified files. Then commit and push without force:

   ```sh
   git -C /secure/recipes-data-cutover add -- book/current/.backup-files.json
   git -C /secure/recipes-data-cutover -c user.name='recipes backup' -c user.email='recipes-backup@localhost' commit -m 'Record backup ownership'
   git -C /secure/recipes-data-cutover push origin HEAD:refs/heads/main
   ```

   A failed verification or push means stop; do not overwrite or delete any
   files. The checked-out data and command output are private.
5. After reviewing and testing the candidate from a trusted checkout, install
   it once, while automation and writes remain stopped:

   ```sh
   sudo install -o root -g root -m 755 deploy/bin/recipes-ops-next /usr/local/libexec/recipes-ops
   sudo install -o root -g root -m 755 deploy/bin/recipes-ssh-next /usr/local/libexec/recipes-ssh
   ```

   The existing restricted deploy forced-command entry remains unchanged.
   Update `/etc/sudoers.d/recipes-automation` using `visudo` to allow exactly
   `/usr/local/libexec/recipes-ops check` and
   `/usr/local/libexec/recipes-ops deploy-v3 *`; remove the legacy backup and
   deploy grants when cutover succeeds. The forced command strictly validates
   the digest before sudo. This helper does not perform backup itself: **do not
   enable the old workflow or use the deploy key outside the new serialized
   workflow.** The v3 helper rejects both `deploy` and `deploy-v2`; install both
   scripts and remove the old sudo grants before enabling automation. Older
   releases can invoke v2 without the release-order guard. See
   [deployment ordering](deployment-order.md) for upgrades from an existing v2
   installation. Test failure cases, including no-change, push conflict, failed
   backup and recovery, in an isolated environment before production cutover.
6. Before enabling jobs, configure the GitHub `production` environment to allow
   both the application branch `main` and the stable release **tags** used for
   deployment. If using selected deployment branches and tags, add separate
   branch and tag rules (for example `main` and `v*`); a branch rule alone does
   not authorize a release tag. Keep the environment secrets scoped to this
   environment, review protection rules and approvals, and ensure scheduled
   backups will not be indefinitely blocked. Do not relax protection globally.
7. With writes still stopped, set `RECIPES_APP_BACKUP_ENABLED=true` **first**,
   then `RECIPES_AUTOMATION_ENABLED=true`. Manually run **Backup book** from
   application `main`, first against an existing isolated data branch and then
   against data `main`. Inspect each job, the private data revision and the
   production success monitor; stop on any failure. The branch input selects the
   *data* branch, not the application workflow ref.

   Publish a second stable release from the reviewed `main` commit to exercise
   the complete backup-before-deploy flow. Confirm its production environment
   approval, successful fence, backup and deployment steps, digest, health and
   monitor. If it fails, disable automation, keep writes stopped and follow
   [recovery](release-automation-recovery.md); a deploy failure can leave a
   pending marker and requires operator recovery, not an automatic rollback.
   Only after all checks succeed resume writes and normal releases.
   Scheduled and manual
   backups and releases use the same GitHub concurrency group; releases hold it
   through both the backup and deployment. A host-side locked check fences a
   cancelled prior deploy and fails if its recovery marker remains.
   A first installation without a running old app
   requires explicit provisioning, not a silently skipped backup.
   Once the new flow is verified, remove the old backup-only authorized key,
   sudo grant and host-to-GitHub backup credential; retain the restricted
   deploy-only key and forced command.

## Isolated test

The `Backup book` manual workflow accepts an existing alternate data branch.
Only `main` backups ping the production monitor. All new backup and deployment
jobs share the same concurrency group. GitHub may replace a pending run with a
newer pending run; configure missed-run alerts rather than assuming a queue.
Use an isolated branch with an empty `book/current` or a migrated ownership
index; existing unindexed files are rejected.

The archive applier stages a replacement and renames directories. Run it only
in a disposable fresh checkout: process or host failure between renames may
leave that checkout incomplete. A failed job must discard that checkout and
start afresh, never retry using it as authoritative data.

The extractor enforces path, member-type, duplicate, count and expanded-size
limits and maintains an explicit ownership index. It does not inspect export
format versions or manifest metadata. The endpoint deliberately leaves the
manifest's exporter-version and export-time fields empty for stable snapshots;
the normal CLI export still records both.
