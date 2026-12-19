# Deploying `stakhal-agent` on Raspberry Pi 4 (aarch64)

These steps install `stakhal-cli` and `stakhal-agent` alongside an STM32F446 target controller.

## 1. Prerequisites

- Raspberry Pi 4 (aarch64 Linux) with `stlink-tools` (`st-flash`) installed and UART wired on `/dev/serial0` at `115200 8N1`.
- Service user `nest` (or your chosen service user) in the `dialout` and `gpio` groups and permitted to access the ST-Link USB device without `sudo`.

## 2. Install Binaries & Configuration

```bash
sudo install -m 0755 stakhal-cli /usr/local/bin/stakhal-cli
sudo install -m 0755 stakhal-agent /usr/local/bin/stakhal-agent

sudo install -d -m 0755 /etc/stakhal-agent/project
sudo install -m 0644 deploy/config.example.toml /etc/stakhal-agent/config.toml
sudo install -m 0644 deploy/project/stakhal.toml /etc/stakhal-agent/project/stakhal.toml
sudo install -m 0644 <owner-minisign.pub> /etc/stakhal-agent/minisign.pub
```

Create the state directory owned by the service user:

```bash
sudo install -d -o nest -g nest -m 0750 /var/lib/stakhal-agent
```

Optional GitHub token (never store in `config.toml`): create `/etc/stakhal-agent/env` (`chmod 0640`, owned by `root:nest`) containing `STAKHAL_AGENT_GITHUB_TOKEN=...`.

## 3. Initial Bring-Up (run in this exact order)

Run the bring-up commands as the service user (`nest`) **before** enabling the systemd service:

1. Verify a downloaded release bundle offline using the pinned public key:
   ```bash
   sudo -u nest stakhal-agent verify-release /path/to/downloaded-release-dir
   ```

2. Seed `last-good` with the known-good image currently on the board (`adopt` checks the board's `BUILD` banner first and refuses if it does not match `--tag`):
   ```bash
   sudo -u nest stakhal-agent adopt --artifact firmware-v0.1.0.bin --tag v0.1.0
   ```
   (Optionally pass `--manifest manifest.json --signature manifest.json.minisig` to also verify cryptographic signature and SHA-256 against the artifact.)

3. Poll GitHub once without flashing (`check` changes only the ETag cache):
   ```bash
   sudo -u nest stakhal-agent check
   ```

4. Stage (or review staged candidate from `run`) and manually apply an update:
   ```bash
   sudo -u nest stakhal-agent apply
   ```

5. Check `stakhal-agent status` and only then install and enable the systemd service:
   ```bash
   sudo -u nest stakhal-agent status
   sudo install -m 0644 deploy/stakhal-agent.service /etc/systemd/system/stakhal-agent.service
   sudo systemctl daemon-reload
   sudo systemctl enable --now stakhal-agent.service
   sudo systemctl status stakhal-agent.service
   ```

## Hardware Verification Status

The following have **NOT** been verified on real hardware yet and must be tested during bench commissioning:
- End-to-end flashing and `BUILD` banner polling over physical `/dev/serial0` + `st-flash` SWD on the Raspberry Pi 4.
- Rollback execution against a physically misbehaving or mismatched target flash on real STM32F446 hardware.
- Systemd `RestartPreventExitStatus=70` behavior under a live `nest` service environment.
- Live unmocked HTTPS polling against `api.github.com` / `release-assets.githubusercontent.com` from the Pi.
