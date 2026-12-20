# Deploying `stakhal-agent` on Raspberry Pi 4 (aarch64)

These steps install `stakhal-cli` and `stakhal-agent` alongside an STM32F446 target controller.

## 0. Get the files onto the Pi

1. On your build machine, cross-compile both binaries and pack the bundle (optionally including your real `minisign.pub`):
   ```bash
   deploy/make-bundle.sh /path/to/minisign.pub
   ```
   (This requires the `aarch64-unknown-linux-gnu` Rust target and `aarch64-linux-gnu-gcc` linker, and outputs `target/stakhal-agent-bundle.tar.gz`.)

2. Copy the bundle to the Pi with `scp` (a Tailscale address works as `<pi-host>`):
   ```bash
   scp target/stakhal-agent-bundle.tar.gz nest@<pi-host>:~/
   ```

3. On the Pi (logged in as the service user, e.g. `nest`), unpack the bundle into `~/agent-files` and run the installer from there:
   ```bash
   mkdir -p ~/agent-files
   tar -xzf ~/stakhal-agent-bundle.tar.gz -C ~/agent-files
   cd ~/agent-files
   ./deploy/install.sh --dry-run
   ./deploy/install.sh
   ```

`deploy/install.sh` is idempotent: it installs both binaries to `/usr/local/bin`, creates `/etc/stakhal-agent/project`, writes `config.toml` and `project/stakhal.toml` **only if they do not already exist** (printing a diff hint if they differ), installs `minisign.pub` (refusing any `PLACEHOLDER` key), creates `/var/lib/stakhal-agent` owned by the invoking user, and runs host checks. It does **not** enable or start the systemd service.

## 1. Prerequisites

- Raspberry Pi 4 (aarch64 Linux) with `stlink-tools` (`st-flash`) installed and UART wired on `/dev/serial0` at `115200 8N1`.
- Service user (for example `nest`) in the `dialout` and `gpio` groups and permitted to access the ST-Link USB device without `sudo`.
- Synchronized system clock (required for GitHub HTTPS verification and timestamps):
  ```bash
  timedatectl status
  ```
  Confirm `System clock synchronized: yes`.
- **Exclusive hardware access:** no other program (`picocom`, StakHAL, `st-info`) may hold `/dev/serial0` or the ST-Link during bring-up.
- Optional GitHub token (never store in `config.toml`): create `/etc/stakhal-agent/env` (`chmod 0640`, owned by `root:nest`) containing `STAKHAL_AGENT_GITHUB_TOKEN=...`.

## 2. Initial Bring-Up (run in this exact order)

All commands below run **as the service user** (for example `nest`, **not** as root and without `sudo -u nest`), **before** enabling the systemd service.

1. Verify a downloaded release bundle offline using the pinned public key:
   ```bash
   stakhal-agent verify-release /path/to/downloaded-release-dir
   ```

2. Seed `last-good` with the known-good image currently on the board (`adopt` checks the board's `BUILD` banner first and refuses if it does not match `--tag`):
   ```bash
   stakhal-agent adopt --artifact firmware-v0.1.0.bin --tag v0.1.0 \
     --manifest manifest.json --signature manifest.json.minisig
   ```
   (`--manifest` and `--signature` are optional, but recommended so the signature and SHA-256 are verified against the artifact.)

3. Poll GitHub once without flashing (`check` changes only the ETag cache; pass `--json` for machine-readable output):
   ```bash
   stakhal-agent check
   ```

4. Apply an update. **Note:** the `apply` and systemd service steps require a signed release **newer** than the version currently installed on the board. If nothing is staged yet, `apply` performs one poll, verifies and stages the best candidate, prints a summary (current version, candidate tag, SHA-256, programmer, serial port), and asks `Flash now? [y/N]` unless `--yes` is passed (non-interactive runs require `--yes`):
   ```bash
   stakhal-agent apply
   ```

5. Check status (`--json` for machine-readable output) and only then install and enable the systemd service:
   ```bash
   stakhal-agent status
   sudo install -m 0644 ~/agent-files/deploy/stakhal-agent.service /etc/systemd/system/stakhal-agent.service
   sudo systemctl daemon-reload
   sudo systemctl enable --now stakhal-agent.service
   sudo systemctl status stakhal-agent.service
   ```

## Verified on hardware

Tested on a real Raspberry Pi 4 in **December 2026**:
- `stakhal-agent verify-release` (`PASS`)
- Tamper rejection (exit code `2`)
- `stakhal-agent adopt` with a manifest
- Live `stakhal-agent check` against GitHub

Still **unverified** on hardware:
- A real `stakhal-agent apply` flash over physical `/dev/serial0` + `st-flash` SWD
- Rollback on hardware against a misbehaving or mismatched STM32F446 target
- The systemd service (`stakhal-agent.service`, including `RestartPreventExitStatus=70`)
