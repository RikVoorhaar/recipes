# Release and backup automation: initial setup

> **Transition in progress:** The workflows in this branch use app-owned
> backups and are gated by `RECIPES_APP_BACKUP_ENABLED`. The legacy setup below
> describes the currently installed helper, not the new cutover. See
> [app-owned backup transition](app-backup-transition.md) before enabling it.

Do not enable Actions until setup and checks are complete. This uses GitHub-hosted
Actions and root-owned host scripts, not a self-hosted runner or VPS timer. It
requires Debian, OpenSSH, sudo, Python 3, Git, Docker and Compose v2 with
`up --wait`. Use a trusted administrator login for setup.

## Checklist

1. **Install scripts from the existing trusted VPS checkout.** After this PR is
   merged, update that checkout to the reviewed merge commit. From its root, run:

   ```sh
   sudo install -d -o root -g root -m 755 /usr/local/libexec /etc/recipes
   sudo install -d -o root -g root -m 700 /var/lib/recipes
   sudo install -d -o root -g root -m 711 /var/lib/recipes/export
   sudo install -o root -g root -m 755 deploy/bin/recipes-ssh /usr/local/libexec/recipes-ssh
   sudo install -o root -g root -m 755 deploy/bin/recipes-ops /usr/local/libexec/recipes-ops
   ```

   Scripts and their parent directories must remain root-owned and not writable
   by the automation account or container.

2. **Adapt the existing Compose file; do not overwrite it.** Automation uses
   `/etc/recipes/docker-compose.yml` and `/etc/recipes/.env` exclusively. Keep
   your existing proxy, network, settings and persistent data mount; compare
   [the reference Compose file](../deploy/docker-compose.yml) and make only
   these necessary changes:

   - Service and container name: `recipes`; image:
     `${RECIPES_IMAGE:?Set RECIPES_IMAGE to an immutable published image digest}`.
   - Keep the existing `/data` mount and add
     `/var/lib/recipes/export:/export` (never mount it over application data).
   - Set `APP__DATABASE_PATH` to `${RECIPES_DATABASE_PATH:-/data/recipes.sqlite3}`
     and `APP__CONTENT_DIR` to `${RECIPES_CONTENT_DIR:-/data/content}`; preserve
     any existing nondefault paths in `/etc/recipes/.env`.
   - Add the reference healthcheck if missing. Keep Compose and `.env` root-owned;
     `.env` must be mode 600.

   Set exactly one unquoted `RECIPES_IMAGE` line in `.env` to a verified full
   `ghcr.io/rikvoorhaar/recipes@sha256:...` digest. The published v0.1.0 image
   at commit `b62ff67` is the bootstrap release, not the #31 automation: wait
   for its GHCR build to finish and verify its digest. GHCR must be public or
   root must have separate read-only GHCR credentials. Follow
   [operations](operations.md) for data ownership, proxy and initial startup;
   for migration use its [persistent path cutover](operations.md#readable-book-export-and-import).
   Readable exports exclude tokens, drafts and historical revisions: protect
   those separately. Start the selected image and verify the book and health;
   automation refuses a first install or a failed pre-deploy export.

   With shell overrides cleared, record the working image as root:

   ```sh
   sudo -i
   unset RECIPES_IMAGE RECIPES_DATABASE_PATH RECIPES_CONTENT_DIR COMPOSE_FILE COMPOSE_ENV_FILES COMPOSE_PROJECT_NAME
   docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml config --quiet
   docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml up -d --no-deps --wait --wait-timeout 180 recipes
   docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml config --images > /var/lib/recipes/last-successful-image
   chmod 600 /var/lib/recipes/last-successful-image
   exit
   ```

3. **Set up three independent Ed25519 keypairs.** Two are Actions-to-host
   deploy and backup keys; the third is the host-to-GitHub backup key. Initialize
   private `RikVoorhaar/recipes-data` on `main`, and add the third public key as
   a write-enabled deploy key on that repository only (it can also read it).
   Install its unencrypted private key as root-owned mode-600
   `/etc/recipes/backup_key`. Independently verify GitHub's SSH host fingerprint
   against its published fingerprints and put the verified `github.com`
   known-hosts line in root-owned mode-644 `/etc/recipes/github_known_hosts`.
   Never trust unverified `ssh-keyscan` output or reuse the host backup key for
   VPS login.

4. **Restrict host access.** Create an account without Docker group access:

   ```sh
   sudo useradd --no-create-home --home-dir /var/empty/recipes-automation --shell /bin/sh recipes-automation
   sudo install -d -o root -g root -m 755 /var/empty/recipes-automation /var/empty/recipes-automation/.ssh
   ```

   Create root-owned mode-644
   `/var/empty/recipes-automation/.ssh/authorized_keys` with exactly these two
   lines, replacing each placeholder with its corresponding public key:

   ```text
   restrict,command="/usr/local/libexec/recipes-ssh deploy" ssh-ed25519 DEPLOY_PUBLIC_KEY
   restrict,command="/usr/local/libexec/recipes-ssh backup" ssh-ed25519 BACKUP_PUBLIC_KEY
   ```

   Using `visudo`, create root-owned mode-440
   `/etc/sudoers.d/recipes-automation` containing:

   ```text
   recipes-automation ALL=(root) NOPASSWD: /usr/local/libexec/recipes-ops backup, /usr/local/libexec/recipes-ops deploy *
   ```

   The sudo wildcard relies on the root-owned forced command and its strict
   digest validation. Ensure sshd permits public-key login and enforces
   `authorized_keys` and `restrict` (`sshd -T -C ...`); disable other login
   methods, alternate keys, interactive access and other sudo grants.

5. **Configure GitHub.** Independently verify the VPS SSH host fingerprint and
   set these **production environment secrets**:

   - `RECIPES_DEPLOY_SSH_KEY`: deploy private key
   - `RECIPES_BACKUP_SSH_KEY`: backup private key
   - `RECIPES_SSH_KNOWN_HOSTS`: verified VPS known-hosts line
   - `RECIPES_BACKUP_MONITOR_URL`: HTTPS success-ping URL

   Set repository variables `RECIPES_SSH_HOST` (DNS name or IPv4) and
   `RECIPES_SSH_USER` (`recipes-automation`). Leave
   `RECIPES_AUTOMATION_ENABLED` unset until verification. Environment approvals
   must not indefinitely delay scheduled backups. The `production`
   environment's deployment branch/tag rules must permit both application
   `main` (manual and scheduled backups) and the stable release tags (deploys).
   With selected deployment branches and tags, configure separate rules such as
   branch `main` and tag `v*`; branch permission alone does not permit tags.

## Verify and enable

1. Run `make ci` locally. Test the forced keys reject arbitrary commands,
   forwarding, cross-key commands and malformed digests. For isolated tests and
   failure scenarios see [verification and recovery](release-automation-recovery.md).
2. Set repository variable `RECIPES_AUTOMATION_ENABLED` to `true`, then manually
   run **Backup book**. Confirm private `recipes-data` has `main:book/current`
   and the monitor received a success ping; do not expose book contents.
3. Confirm the next stable release includes the merged automation: its release
   workflow builds and deploys the tested image digest. v0.1.0 will not deploy
   automatically. Backups run at 02:23 UTC on GitHub; configure missed-run
   alerts with enough grace for GitHub delays and monitor disabled schedules.

For deployment failures, sensitive logs, pending markers and safe recovery,
use the [recovery reference](release-automation-recovery.md).
