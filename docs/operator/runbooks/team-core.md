# Team core runbook

The team core is the headless MasterRL server that a team shares. The owner installs it from the desktop app (Team → choose a machine → Install the server). It runs as a user service of the account that installed it:

- Linux and WSL2: `systemctl --user status masterrl-team`. On WSL2, keep systemd user services enabled and the laptop on an always-on power setting.
- macOS: `launchctl print gui/$(id -u)/dev.masterrl.team`.

Everything lives in `~/.local/share/masterrl-team/`:

| Path           | What it is                                                                                  |
| -------------- | ------------------------------------------------------------------------------------------- |
| `current`      | Link to the running release. `previous` exists only while an upgrade is being checked.      |
| `pg/`          | The team database. It has no TCP listener; only this account can open `socket/`.            |
| `objects/`     | Artifacts, checkpoints and uploads.                                                         |
| `postgres.log` | Database log. The server logs go to the service log (`journalctl --user -u masterrl-team`). |

## Check that it is healthy

1. On the core: `curl -fsS http://127.0.0.1:9091/readyz` returns 200. Port 9091 listens on loopback only.
2. From a member's computer: the desktop shows the team as reachable, and Team → Overview lists the machines.
3. Run the soak for a longer check (below).

## Back up

The desktop's backup tool covers Solo setups only. For a team core, stop nothing; run as the service account:

```sh
base=~/.local/share/masterrl-team
pg_dump -h "$base/socket" -U masterrl -Fc postgres > team-$(date -u +%F).dump
tar -czf objects-$(date -u +%F).tar.gz -C "$base" objects
```

Use `current/postgres/bin/pg_dump` if no `pg_dump` is on `PATH`. Keep both files together, off the machine. Secrets in members' keychains are not in the backup.

## Restore

1. `systemctl --user stop masterrl-team` (macOS: `launchctl bootout gui/$(id -u)/dev.masterrl.team`).
2. Start only the database: `pg_ctl -D "$base/pg" -w start -o "-h '' -k '$base/socket'"`.
3. `pg_restore -h "$base/socket" -U masterrl -d postgres --clean --if-exists team-DATE.dump`, then `pg_ctl -D "$base/pg" -w stop -m fast`.
4. Replace `objects/` with the archive from the same date, then start the service again.

## Upgrade and roll back

Upgrade from the owner's desktop (Team → Install the server). The installer keeps the team address and owner, starts the new release and waits up to 90 seconds for `/readyz`. If it does not become ready, it switches back to the previous release by itself. A rollback does not undo database migrations, so take a backup before you upgrade.

## Soak

From any computer, with a member's access token (keep it out of shell history):

```sh
MRL_SERVER=https://team.example:8443 MRL_TOKEN=... \
  node tools/soak/run.mjs team-soak.jsonl 604800 60 --team ORG_ID
```

It samples the team overview every minute for seven days and fails if the core does not answer or no machine is online. Keep a training job running on the team during the soak to cover real load.

## Common problems

- **Members see "unreachable"**: check `readyz` on the core, the TLS certificate (`cert.pem`, `key.pem` next to `current`) and that the address in members' `team.trusted_cores` matches exactly.
- **Service keeps restarting**: read `journalctl --user -u masterrl-team -n 200` and `postgres.log`.
- **Removed member still has access**: removal takes effect at once in Team → Members; ask the owner to check the member list.
