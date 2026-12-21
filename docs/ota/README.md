# StakHAL OTA Architecture Diagrams

This directory documents the design, safety boundaries, and hardware wiring of `stakhal-agent` and `stakhal-cli` on branch `feat/ota-agent`. Each diagram is a plain, hand-written static SVG with an opaque white background so it renders cleanly on both light and dark GitHub themes.

> **Verification status (Raspberry Pi 4, December 2026):** `verify-release`, tamper rejection (exit `2`), `adopt`, a live `check` against GitHub, and `stakhal-cli` flashing with `st-flash` plus the `BUILD` version check have been verified on real hardware. Still **unverified** on hardware: the agent's `apply` flash end to end, rollback on hardware, the systemd service, and bit-banged SWD over Pi GPIO on the custom PCB. Dashed outlines mark unverified or planned items.

> **CLI reference:** `stakhal-agent` supports `run [--once] [--poll-interval-s N]`, `check [--refresh] [--json]`, `apply [--tag T] [--yes]`, `adopt --artifact F --tag vX.Y.Z [--manifest M --signature S]`, `status [--json]`, `clear-failed <tag>`, and `verify-release <dir>`.

---

## 1. System Overview

![System overview showing GitHub build and release, Raspberry Pi agent and CLI, and STM32F446 target board](img/01-overview.svg)

A release starts when a developer pushes an annotated `vX.Y.Z` tag. GitHub Actions runs host tests, builds the `Release` firmware with the pinned Arm toolchain, generates `firmware.bin` and `manifest.json`, signs `manifest.json` with the `minisign` secret key in GitHub Secrets, and publishes all three files as a GitHub Release. On the Raspberry Pi 4, `stakhal-agent` polls over HTTPS with an ETag (caching the last verified candidate so a `304` never hides an unstaged update), verifies the signature before parsing `manifest.json` along with `sha256`, `mcu`, `preset`, and size bounds, decides whether the release is newer and allowed, and stages it. In default `manual` mode the operator approves flashing with `stakhal-agent apply`, which invokes `stakhal-cli` to write the image via `st-flash` over SWD through the Nucleo ST-Link USB cable and checks the `BUILD` banner over `/dev/serial0`. A matching banner promotes the image to `last-good`; a mismatch triggers rollback to `last-good` (rollback and end-to-end agent `apply` are not yet verified on real hardware).

---

## 2. Update Decision Tree

![Decision tree showing the checks stakhal-agent performs before staging or flashing a verified release](img/02-decision.svg)

After a release passes signature, manifest, size, and SHA-256 checks (failures reject the release and deliberately do not store the new ETag), `stakhal-agent` evaluates a conservative decision tree before touching the board. It stops when the candidate is not newer than the board's `BUILD` version (unless `allow_downgrade` is enabled), refuses updates when the board runs a development, dirty, or unknown build (unless `replace_dev_builds` is enabled), refuses when no `last-good` rollback image has been recorded via `adopt` (when `require_last_good` is enabled), and defers when the optional `[gate].command` exits non-zero or the board is unresponsive. Tags that already failed are never retried automatically. By default `policy.mode` is `manual`, so eligible updates are staged until you run `stakhal-agent apply`; `auto` mode invokes the flash immediately (unverified on hardware).

---

## 3. Single Flash Sequence

![Vertical sequence diagram of one SWD flash with agent, stakhal-cli, serial port, and st-flash/STM32 lifelines plus exit code table](img/03-flash-sequence.svg)

When flashing begins, `stakhal-agent` delegates hardware access to `stakhal-cli flash <project_dir> --artifact <fw> --expect vX.Y.Z --skip-if-current`, which acquires the exclusive flock `/run/lock/stakhal-flash.lock` and executes the validated SWD `FlashPlan`: open `/dev/serial0` at `115200 8N1`, poll `BUILD` to read the running version, send `STOP`, release the serial port, run `st-flash --reset write firmware.bin 0x08000000` (up to 3 attempts), reopen `/dev/serial0`, and poll `BUILD` again to verify the new version. On exit `0` the agent records success and saves the new `last-good` image; on exit `2` (banner mismatch) or `3` (flash failure) it adds the tag to `failed_tags` and rolls back to `last-good` without `--skip-if-current` (unverified on hardware; rollback failure enters terminal `Failed` with exit code `70`); on exit `4` (policy, lock, or unresponsive) it waits and retries without rolling back; and on exit `5` (invalid plan or manifest) it stops without rolling back.

---

## 4. Agent State Machine

![State machine showing Idle, Staged, Installing, Verifying, Rolled back, Blocked, and terminal Failed states](img/04-states.svg)

The agent persists five `AgentPhase` values in `/var/lib/stakhal-agent/state.json` (`Idle`, `Staged`, `RolledBack`, `Blocked`, and `Failed`) and moves through the active steps `Installing` and `Verifying` during updates. From `Idle`, a poll that discovers and verifies an eligible release moves to `Staged`; `apply` (or `auto` mode) enters `Installing` and then `Verifying`. A matching `BUILD` banner returns to `Idle` with an updated `last-good` image. Repeated exit `4` / unresponsive deferrals reaching `max_blocked_retries` enter `Blocked`; a failed install or banner mismatch whose rollback succeeds enters `RolledBack` (keeping the bad tag out of automatic retries until `clear-failed <tag>` or `adopt`); and a failed rollback or missing rollback image enters terminal `Failed` and exits with code `70`, matching `RestartPreventExitStatus=70` in `deploy/stakhal-agent.service`.

---

## 5. Trust and Safety Boundaries

![Trust and safety diagram separating untrusted GitHub release inputs from the pinned key and guards on the Raspberry Pi](img/05-trust.svg)

Everything coming from the network is treated as untrusted data: `stakhal-agent` only speaks HTTPS to allowlisted GitHub hosts, refuses disallowed redirects, enforces streaming size limits (`manifest.json` 64 KiB, `.minisig` 4 KiB, `firmware.bin` 512 KiB by default), never executes code or scripts from a release, and verifies the `minisign` signature against the admin-owned public key in `/etc/stakhal-agent/minisign.pub` before parsing `manifest.json` (placeholder keys are refused by both `deploy/install.sh` and the binary). Inside the Pi boundary, `manual` mode is the default, `apply` refuses non-interactive runs without `--yes`, the agent never commands hardware motion, serial writes are restricted to the allowlist (`STOP`, `BUILD`, `STAGE`, `POS`), flashing holds `/run/lock/stakhal-flash.lock`, and atomic state writes (`fsync` + `rename` + parent dir `fsync`) protect `state.json` and the `last-good` rollback image.

---

## 6. Hardware Setups

![Two-panel hardware diagram comparing the current Nucleo-F446RE prototype wiring with the planned custom PCB SWD and serial headers](img/06-hardware.svg)

**Panel A (current prototype):** the Raspberry Pi 4 connects to the Nucleo-F446RE through the on-board ST-Link USB cable (power, SWD flashing via `st-flash`, and the USART2 virtual COM port) plus jumper wires from Pi header pins `GPIO14` (TXD) to `PC11` (USART3 RX) and `GPIO15` (RXD) from `PC10` (USART3 TX) for the `/dev/serial0` command link and `BUILD` banner. Optional `BOOT0` (`GPIO17`) and `NRST` (`GPIO6`) wires for the ROM UART bootloader route are shown dashed and grey because that path is flaky on the bare board and not used for OTA. **Panel B (planned custom PCB):** Pi serial connects to USART2 on header `J10`, and OpenOCD bit-banged SWD (`openocd-gpio` via `linuxgpiod`) drives `GPIO22` (`SWCLK`), `GPIO23` (`SWDIO`), and `GPIO6` (`NRST`) on header `J11`. The custom PCB wiring and `openocd-gpio` config parse on the Pi, but have not yet been tested against a real target.
