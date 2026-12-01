# App-owned backup transition (not yet production-ready)

The current production schedule and deploy helper still use the host backup
implementation described in [release automation](release-automation.md).
The new endpoint and test workflow do **not** replace those operations yet.
Do not disable the legacy backup or enable the test workflow on the production
data branch.

The owner has authorized a one-time operator-assisted cutover; routine releases
and export-format changes must not require further host commands. No host
changes are performed by this branch. Before cutover, the replacement deploy
helper and serialized production workflow still need to be implemented and
tested together. In particular, the currently installed helper always invokes
its own backup before deploying and cannot update itself or configure the
endpoint token through the restricted SSH interface.

## Required cutover sequence

1. Stop/serialize automated releases, scheduled backups, and recipe writes.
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
3. Install the tested replacement restricted helper once, then deploy the
   endpoint-capable image only after the verified legacy backup. The
   replacement, its exact install commands, and its failure and rollback
   behavior are not implemented yet; do not perform this step from this draft.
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
5. Test backup and deployment together, including no-change, push conflict,
   failed backup and rollback, then enable production automation. Scheduled
   and manual backups must share a lock covering the entire pre-release
   backup–deploy interval. Do not resume writes between the final verified
   legacy backup in step 1 and bootstrap.
   A first installation without a running old app
   requires explicit provisioning, not a silently skipped backup.

## Isolated test

`Test app-owned backup` is a deliberately manual workflow restricted to an
existing non-`main` data branch. It requires the endpoint-capable app to be
running with the configured token, and the two GitHub secrets above. It is not
coordinated with the legacy host helper, does not ping the production success
monitor, and is not a production backup. Use an isolated branch with an empty
`book/current`; existing unindexed files are rejected.

The extractor enforces path, member-type, duplicate, count and expanded-size
limits and maintains an explicit ownership index. It does not inspect export
format versions or manifest metadata. The endpoint deliberately leaves the
manifest's exporter-version and export-time fields empty for stable snapshots;
the normal CLI export still records both.
