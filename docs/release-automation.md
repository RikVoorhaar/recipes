# Release and backup automation

**Do not enable until bootstrap and isolated tests are complete.** This runs
root-owned automation with Docker access; the SSH account itself must not have
Docker access or any other sudo grants. No runner, timer, Git checkout, or
OpenCode installation is needed on the VPS. These instructions assume Debian,
OpenSSH, sudo, Python 3, Git, Docker and Compose v2 supporting `up --wait`.
The service is named and container-named `recipes`; the image repository is
fixed to `ghcr.io/rikvoorhaar/recipes`.

## Bootstrap

1. On a trusted workstation, review `deploy/bin/recipes-ssh`,
   `deploy/bin/recipes-ops` and `deploy/docker-compose.yml`. Copy those three
   files to the host by your normal administrator channel. Do not copy a
   repository checkout or credentials from another infrastructure project.
   As root install the reviewed copies (replace the source paths below):

   ```sh
   install -d -o root -g root -m 755 /usr/local/libexec /etc/recipes
   install -d -o root -g root -m 700 /var/lib/recipes
   install -d -o root -g root -m 711 /var/lib/recipes/export
   install -o root -g root -m 755 /path/to/recipes-ssh /usr/local/libexec/recipes-ssh
   install -o root -g root -m 755 /path/to/recipes-ops /usr/local/libexec/recipes-ops
   install -o root -g root -m 644 /path/to/docker-compose.yml /etc/recipes/docker-compose.yml
   ```

   All parent directories and scripts must remain root-owned and not writable
   by the SSH account or container. Host-specific proxy/mount changes belong in
   this root-owned Compose file. Preserve container name `recipes`, service
   name `recipes`, fixed `${RECIPES_IMAGE}` image, `/data` and
   `/var/lib/recipes/export:/export` mounts and the healthcheck. Never mount
   the export mount over application data. Configure the Traefik network and
   DNS as described in [operations](operations.md).

2. Create three **independent** Ed25519 keypairs securely: deploy and backup
   Actions-to-host keys, and host-to-GitHub backup key. Install the latter as a
   **write-enabled deploy key on private `RikVoorhaar/recipes-data` only**;
   GitHub deploy keys with write access can also read that repository. This is
   not a write-only Git permission. Initialize its `main` branch first. Install
   its private key as root-only `/etc/recipes/backup_key` (mode 600). The key
   must be usable noninteractively (no passphrase) and must not be reused for
   SSH access to the host. The GHCR package must be public, or the host must
   separately have root-owned read-only GHCR credentials. Pin GitHub's host key in
   root-owned `/etc/recipes/github_known_hosts`: obtain a host key independently,
   compare its fingerprint with GitHub's published SSH fingerprints over a
   trusted channel, and install the verified `github.com` known-hosts line
   mode 644. Do not accept unverified `ssh-keyscan` output.

3. Create a dedicated `recipes-automation` account with no group memberships
   granting Docker access, and a root-owned home and `authorized_keys`:

   ```sh
   useradd --no-create-home --home-dir /var/empty/recipes-automation --shell /bin/sh recipes-automation
   install -d -o root -g root -m 755 /var/empty/recipes-automation
   install -d -o root -g root -m 755 /var/empty/recipes-automation/.ssh
   ```

   Put exactly these two lines, substituting the respective **public** keys, in
   `/var/empty/recipes-automation/.ssh/authorized_keys`, owned root:root mode 644. Each line is one line, including its key type and key:

   ```text
   restrict,command="/usr/local/libexec/recipes-ssh deploy" ssh-ed25519 DEPLOY_PUBLIC_KEY
   restrict,command="/usr/local/libexec/recipes-ssh backup" ssh-ed25519 BACKUP_PUBLIC_KEY
   ```

   Ensure sshd permits this account's public-key login and enforces
   `authorized_keys` and `restrict`. Do not enable other login methods for this
   account; verify effective sshd policy (`sshd -T -C ...`). Using `visudo`,
   install root-owned mode-440 `/etc/sudoers.d/recipes-automation`:

   ```text
   recipes-automation ALL=(root) NOPASSWD: /usr/local/libexec/recipes-ops backup, /usr/local/libexec/recipes-ops deploy *
   ```

   The wildcard is safe only in combination with the root-owned forced-command
   front door and its strict digest validation; the root operation validates it
   again. Do not allow this account an interactive shell, alternate SSH keys,
   unrestricted sudo, writable scripts, or Docker group membership. Test that
   arbitrary commands, forwarding, backup-key deploy, and malformed digests
   are rejected before enabling Actions.

4. Create `/etc/recipes/.env` mode 600 containing `RECIPES_IMAGE` with a
   verified existing GHCR digest and optional app settings as in
   [operations](operations.md). Set up `/etc/recipes/recipes-data` for UID/GID 10001. For migration, restore the verified readable book and provision new
   tokens as documented there; this export does **not** preserve tokens, drafts,
   or historical revisions. Retain independent protected backups of that private
   state. For a fresh empty directory only, use
   `install -d -m 700 -o 10001 -g 10001 /etc/recipes/recipes-data`.
   Initial install is deliberately manual. As root, after reviewing `.env` and
   the Compose file:

   ```sh
   docker compose -f /etc/recipes/docker-compose.yml config --quiet
   docker compose -f /etc/recipes/docker-compose.yml up -d --no-deps --wait --wait-timeout 180 recipes
   docker compose -f /etc/recipes/docker-compose.yml config --images > /var/lib/recipes/last-successful-image
   chmod 600 /var/lib/recipes/last-successful-image
   ```

   Check its health and migrated book. Automated deployment
   refuses to proceed if no service is running or its pre-deploy export fails;
   it will never silently treat this as a first install.

5. Independently verify the VPS SSH host key fingerprint with the administrator
   through a trusted channel; put its exact known-hosts line in GitHub
   environment secret `RECIPES_SSH_KNOWN_HOSTS`. Configure the `production`
   environment secrets `RECIPES_DEPLOY_SSH_KEY`, `RECIPES_BACKUP_SSH_KEY`, and
   `RECIPES_BACKUP_MONITOR_URL` (HTTPS success-ping URL). Set repository
   variables `RECIPES_SSH_HOST` (DNS name or IPv4) and `RECIPES_SSH_USER`
   (`recipes-automation`). Keep the two private SSH keys separate and never
   print them. Set repository variable `RECIPES_AUTOMATION_ENABLED` to `true`
   only after completing verification. Use environment protections as desired,
   taking care that approvals do not indefinitely delay scheduled backups.

## Verification and recovery

Use a separate test host and a separate test data repository or deliberately
plan the first production release. The host script fixes the production backup
repository name, so isolated end-to-end testing requires an independently
reviewed test copy with only that constant changed; never point a test at the
real book. Run `python3 -m unittest discover -s tests -p 'ops_release_test.py'
-v` and `make ci` locally. The local test uses a temporary Git repository and
mock Docker, not a VPS or GitHub. Test forced-key restrictions with invalid
commands and each other key's command, a failed export/push, a no-change
backup, a changed export, lock contention, a failed healthcheck, and a release
from the isolated setup before trusting production. Trigger the backup
workflow manually after provisioning; confirm the private repository's
`main:book/current` and external monitor, without publishing its contents.

Nightly scheduling is GitHub-hosted at 02:23 UTC. Configure the external
missed-run monitor with a grace period allowing GitHub delays (for example 48
hours), and alerts to an operator. GitHub may disable schedules after 60 days
of public-repository inactivity; inspect the Actions workflow, re-enable the
schedule if disabled, run a manual backup, and investigate any alert. The
success ping occurs only after a successful SSH backup, including the verified
no-change case; ping failures also fail the workflow.

The shared host flock serializes nightly backup and deploy. A deploy backs up
before pulling/replacing; a failed pre-deploy backup leaves the running service
untouched. Once replacement begins, failure or timeout may leave a new or
unhealthy container. Inspect Compose health and logs privately. The files
`/var/lib/recipes/last-successful-image` and `previous-successful-image` record
successful image digests; retain GHCR images and verify the appropriate digest
before manually setting `RECIPES_IMAGE` and recreating only the service. Schema
migrations are **not** rolled back atomically with an image rollback. Assess
compatibility first; restore into a separate fresh database using the
documented procedure if needed, and protect tokens/drafts separately.

Backups clone fresh `main`, export a checked managed tree and push only changes
under `book/current`. A concurrent external Git writer can cause a failed push;
investigate and retry, never force-push. Metadata-only timestamp or app-version
changes do not create commits. Keep the repository private: book exports are
sensitive. Workflows and host scripts suppress book and command output, but
operators must also avoid sharing private logs and data.
