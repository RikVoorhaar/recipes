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
   the export mount over application data. Preserve the base file's
   `${RECIPES_DATABASE_PATH:-...}` and `${RECIPES_CONTENT_DIR:-...}` settings;
   they are the single persistent source for restored paths. Configure the Traefik network and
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
   the Compose file. Clear shell overrides so these commands and automation
   select the same image and data paths:

   ```sh
   unset RECIPES_IMAGE RECIPES_DATABASE_PATH RECIPES_CONTENT_DIR COMPOSE_FILE COMPOSE_ENV_FILES COMPOSE_PROJECT_NAME
   docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml config --quiet
   docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml up -d --no-deps --wait --wait-timeout 180 recipes
   docker compose --env-file /etc/recipes/.env -f /etc/recipes/docker-compose.yml config --images > /var/lib/recipes/last-successful-image
   chmod 600 /var/lib/recipes/last-successful-image
   ```

   For migration, carry out the exact persistent path cutover and secret-safe
   effective-config validation in [Readable book export and import](operations.md#readable-book-export-and-import),
   then verify the migrated book with the base file alone. An import-only
   override does not persist into automation. Check health and the book. Automated deployment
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

The shared host flock serializes nightly backup and deploy. Each spawned client
inherits the locked descriptor and runs in a separate session, so losing or
killing the SSH-side parent does not release the lock while that client remains
alive. A pending deployment also blocks scheduled backups until explicitly
recovered; the missed-run monitor will therefore alert. A failed pre-deploy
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
replacement: inspect the private diagnostics, fix the cause, and rerun the
failed release job in GitHub Actions. Do not change the selected image merely
to clear such a failure.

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
chat. The latter contains timestamped fixed stage/category/status labels only,
not raw Git/Docker output. For example, `git-clone host-key` means verify
`/etc/recipes/github_known_hosts`, `git-clone authentication` means check the
scoped key, `git-push git-conflict` means inspect the remote branch, and
`docker-compose health` means inspect the container. `command-failed` means
check host service/network/container logs; `state-write io-error` means check
disk space and root-owned file permissions. Missing logs can indicate a
permissions or full-disk problem.

A failed `docker exec ... export` also writes up to 8 KiB of its stderr to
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
`/var/lib/recipes/deploy-pending.json`, exit the lock shell, and re-enable
automation. Never delete data or force-push to recover a failed deployment.

Backups clone fresh `main`, export a checked managed tree and push only changes
under `book/current`. A concurrent external Git writer can cause a failed push;
investigate and retry, never force-push. Metadata-only timestamp or app-version
changes do not create commits. Keep the repository private: book exports are
sensitive. Workflows and host scripts suppress book and command output, but
operators must also avoid sharing private logs and data.
