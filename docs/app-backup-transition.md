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

1. Stop/serialize automated releases and scheduled backups. Run the existing
   host backup against the running old app and independently verify the
   resulting private `recipes-data` commit and readable files. If the legacy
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
4. Initialize ownership of the existing `book/current` files without adopting
   unrelated files. The new importer refuses an existing unindexed tree rather
   than assuming every file is managed. A verified migration procedure for
   the legacy manifest is still required.
5. Test backup and deployment together, including no-change, push conflict,
   failed backup and rollback, then enable production automation. Scheduled
   and manual backups must share a lock covering the entire pre-release
   backup–deploy interval. A first installation without a running old app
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
format versions. It compares manifest metadata without `exported_at` and
`app_version` to avoid committing purely volatile changes.
