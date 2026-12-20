# StakHAL OTA Architecture Diagrams

This directory documents the end-to-end design, safety boundaries, and hardware wiring of `stakhal-agent` and `stakhal-cli` as implemented on branch `feat/ota-agent`. Each diagram is stored as a standalone Mermaid source under `docs/ota/diagrams/` and embedded below (GitHub renders Mermaid blocks natively).

> **Verification status (Raspberry Pi 4, December 2026):** `verify-release`, tamper rejection (exit `2`), `adopt` with a manifest, and a live `check` against GitHub have been verified on real hardware. A real `apply` flash, hardware rollback, the systemd service, and bit-banged `openocd-gpio` on the planned custom PCB are **still unverified** and are marked in the diagrams.

> **CLI reference:** `stakhal-agent` supports `run [--once] [--poll-interval-s N]`, `check [--refresh] [--json]`, `apply [--tag T] [--yes]`, `adopt --artifact F --tag vX.Y.Z [--manifest M --signature S]`, `status [--json]`, `clear-failed <tag>`, and `verify-release <dir>`.

---

## 1. System Overview

Source: [diagrams/01-system-overview.mmd](diagrams/01-system-overview.mmd)

This flowchart traces a firmware release from an annotated Git tag push (`vX.Y.Z`) through GitHub Actions, signing, publication as a GitHub Release, polling on the Raspberry Pi 4, verification, staging, flashing via `stakhal-cli` (`st-flash` over SWD), and post-flash confirmation via the `BUILD` banner on `/dev/serial0`.

```mermaid
flowchart TD
    subgraph DEV["Developer & CI (Build Side)"]
        A["Developer pushes annotated tag vX.Y.Z"] --> B["GitHub Actions workflow"]
        B --> C["Run host unit tests"]
        C --> D["Build Release firmware with pinned Arm toolchain"]
        D --> E["Create firmware.bin and manifest.json"]
        E --> F["Sign manifest.json with minisign<br/>(secret key in GitHub Secrets)"]
        F --> G["Publish GitHub Release<br/>(firmware.bin, manifest.json, manifest.json.minisig)"]
    end

    subgraph PI["Raspberry Pi 4 (Field Device)"]
        H["stakhal-agent<br/>(poll over HTTPS with ETag)"]
        I["Verify signature, manifest, sha256, size<br/>(LIVE check verified Dec 2026)"]
        J["Stage candidate in /var/lib/stakhal-agent/staging"]
        K["stakhal-cli flash<br/>(SWD via st-flash) [unverified on HW]"]
        L["Read BUILD banner over /dev/serial0<br/>to confirm version [unverified on HW]"]
    end

    subgraph MCU["STM32F446 Target (Nucleo)"]
        M["Flash via ST-Link USB SWD<br/>(0x08000000)"]
        N["UART3 command link<br/>(115200 8N1)"]
    end

    G -->|"HTTPS GET api.github.com<br/>(If-None-Match ETag)"| H
    H --> I
    I --> J
    J -->|"manual: stakhal-agent apply<br/>auto: daemon [unverified on HW]"| K
    K -->|"st-flash --reset write"| M
    M --> N
    N -->|"AA_BUILD: vX.Y.Z"| L
    L -->|"confirm or roll back [unverified on HW]"| H

    subgraph LEGEND["Legend"]
        L1["Verified on Pi 4 (Dec 2026): verify-release, tamper exit 2, adopt, live check"]
        L2["Unverified on HW: real apply flash, rollback, systemd service"]
    end

    style L1 fill:#e6f4ea,stroke:#137333,color:#137333
    style L2 fill:#fef7e0,stroke:#b06000,color:#b06000
    style K fill:#fef7e0,stroke:#b06000,color:#202124
    style L fill:#fef7e0,stroke:#b06000,color:#202124
```

---

## 2. Agent Poll, Verify, and Decision Flow

Source: [diagrams/02-poll-verify-decision.mmd](diagrams/02-poll-verify-decision.mmd)

This diagram shows how `stakhal-agent` chooses the highest strict semver release (`vMAJOR.MINOR.PATCH`, skipping drafts, disallowed prereleases, and invalid tags), handles HTTP `304 Not Modified` without hiding unstaged verified candidates, verifies the `minisign` signature before parsing `manifest.json`, checks manifest fields plus actual size and SHA-256, persists the ETag only after verification succeeds (and never from read-only `check`), and walks through the update decision table, gate command, and `manual` vs `auto` mode.

```mermaid
flowchart TD
    START(["Poll trigger: run tick, check, or apply"]) --> HTTPS["HTTPS GET api.github.com/repos/OWNER/REPO/releases?per_page=30"]
    HTTPS --> STATUS{"HTTP status?"}
    STATUS -->|"Network error"| BACKOFF["Exponential backoff and retry later"]
    STATUS -->|"304 Not Modified"| REUSE["Reuse cached_candidate if verified"]
    REUSE --> HAVE_CAND{"Candidate available?"}
    HAVE_CAND -->|"No"| DONE_NONE(["Nothing to do"])
    HAVE_CAND -->|"Yes"| DOWNLOAD
    STATUS -->|"200 OK"| SELECT["Select highest strict semver vMAJOR.MINOR.PATCH (skip drafts, disallowed prereleases, invalid tags)"]
    SELECT --> HAS_REL{"Eligible release found?"}
    HAS_REL -->|"No"| CLEAR["Store ETag, clear cached_candidate"]
    CLEAR --> DONE_NONE
    HAS_REL -->|"Yes (require manifest.json, .minisig, firmware.bin)"| DOWNLOAD["Download assets from allowlisted HTTPS hosts (streaming size limits)"]

    DOWNLOAD --> SIG["Verify minisign signature against pinned /etc/stakhal-agent/minisign.pub BEFORE parsing manifest.json"]
    SIG -->|"Invalid"| REJECT["Reject candidate (do NOT store new ETag)"]
    SIG -->|"Valid"| MANIFEST["Parse manifest.json and check tag, mcu, preset, max_firmware_bytes"]
    MANIFEST -->|"Mismatch"| REJECT
    MANIFEST -->|"Valid"| HASH["Verify firmware.bin actual size and SHA-256"]
    HASH -->|"Mismatch"| REJECT
    HASH -->|"Valid"| SAVE_CACHE["Persist ETag + cached_candidate (verified=true) in state.json (run only; check is read-only)"]

    SAVE_CACHE --> BANNER["Query board BUILD banner via stakhal-cli banner --json"]
    BANNER --> DECIDE{"Decision table"}

    DECIDE -->|"phase == Failed"| TERM["TerminalFailed (exit 70, manual recovery)"]
    DECIDE -->|"phase == Blocked"| BLK["BlockedUntilIntervention"]
    DECIDE -->|"tag in failed_tags"| SKIP["SkipFailedTag (never auto-retry)"]
    DECIDE -->|"Board unresponsive (exit 4)"| DEFER_U["DeferUnresponsive (increment blocked_count)"]
    DECIDE -->|"CLI error"| DEFER_C["DeferCliError (increment blocked_count)"]
    DECIDE -->|"candidate == board version"| UPTODATE["UpToDate: no flash"]
    DECIDE -->|"candidate < board and !allow_downgrade"| DOWNG["RefuseDowngrade"]
    DECIDE -->|"Dev/Dirty/Unknown and !replace_dev_builds"| NONREL["RefuseNonRelease"]
    DECIDE -->|"require_last_good and last_good is None"| NOLG["RefuseMissingLastGood (run adopt first)"]
    DECIDE -->|"Eligible to update"| STAGE["Stage verified assets in staging/vX.Y.Z"]

    STAGE --> MODE{"policy.mode?"}
    MODE -->|"manual (default)"| WAIT["Wait for stakhal-agent apply (prompts unless --yes)"]
    MODE -->|"auto [unverified on HW]"| GATE
    WAIT --> GATE{"gate.command exit code?"}
    GATE -->|"Non-zero"| GDEFER["DeferredGate (retry later)"]
    GATE -->|"0 or empty"| FLASH["Run stakhal-cli flash [unverified on HW]"]

    subgraph LEGEND["Legend"]
        L1["Verified on Pi 4 (Dec 2026): HTTPS poll, signature/tamper check, live check"]
        L2["Unverified on HW: auto mode install, gate command execution, flash"]
    end

    style L1 fill:#e6f4ea,stroke:#137333,color:#137333
    style L2 fill:#fef7e0,stroke:#b06000,color:#b06000
    style FLASH fill:#fef7e0,stroke:#b06000,color:#202124
```

---

## 3. Single Flash Sequence

Source: [diagrams/03-flash-sequence.mmd](diagrams/03-flash-sequence.mmd)

This sequence diagram follows the real SWD `FlashPlan` steps executed when `stakhal-agent` invokes `stakhal-cli flash`: acquire `/run/lock/stakhal-flash.lock`, configure serial (`115200 8N1`), poll `BUILD`, send `STOP`, release the serial port, invoke `st-flash --reset write firmware.bin 0x08000000`, reopen serial, and poll `BUILD` again. It also maps every `stakhal-cli` exit code (`0`, `2`, `3`, `4`, `5`) to the agent's action, including rollback without `--skip-if-current` and terminal exit `70` if rollback fails.

```mermaid
sequenceDiagram
    autonumber
    participant Agent as stakhal-agent
    participant CLI as stakhal-cli
    participant Serial as Serial (/dev/serial0)
    participant Flasher as st-flash (SWD)
    participant MCU as STM32F446

    Note over Agent,MCU: End-to-end apply flash and rollback sequence [unverified on real Pi 4 + STM32F446 hardware]

    Agent->>Agent: Verify staged sha256 and run gate.command (defer if non-zero)
    Agent->>CLI: flash <project_dir> --artifact <fw> --expect vX.Y.Z --skip-if-current
    CLI->>CLI: Acquire flock (/run/lock/stakhal-flash.lock)

    CLI->>Serial: Step 1: SerialConfig (115200 8N1)
    CLI->>Serial: Step 2: PollCommand "BUILD" (timeout 2000ms, interval 300ms)
    Serial->>MCU: BUILD
    MCU-->>Serial: AA_BUILD: v0.1.0
    Serial-->>CLI: Preflight banner matched

    CLI->>Serial: Step 3: SerialSend "STOP"
    Serial->>MCU: STOP
    CLI->>Serial: Step 4: SerialRelease (close port)

    CLI->>Flasher: Step 5: st-flash --reset write firmware.bin 0x08000000 (timeout 60s, max 3 tries)
    Flasher->>MCU: SWD erase, write, verify, reset
    Flasher-->>CLI: Exit status

    CLI->>Serial: Step 6: SerialConfig (115200 8N1, reopen)
    CLI->>Serial: Step 7: PollCommand "BUILD" (timeout 5000ms, interval 300ms)
    Serial->>MCU: BUILD
    MCU-->>Serial: AA_BUILD: vX.Y.Z
    Serial-->>CLI: Post-flash banner

    CLI->>CLI: Release flash lock and exit with code

    alt exit 0 (verified match)
        CLI-->>Agent: exit 0 (verified)
        Agent->>Agent: Store new last_good, set installed_tag, clear staged, phase = Idle
    else exit 2 (banner mismatch or rejected) or exit 3 (flash failed)
        CLI-->>Agent: exit 2 or exit 3
        Agent->>Agent: Add tag to failed_tags, clear staged
        Agent->>CLI: Rollback: flash <project_dir> --artifact <last_good> --expect <last_good_tag> (NO --skip-if-current)
        alt rollback succeeds (exit 0)
            Agent->>Agent: phase = RolledBack (never auto-retry failed tag)
        else rollback fails or no last_good
            Agent->>Agent: phase = Failed, exit 70 (terminal; systemd RestartPreventExitStatus=70)
        end
    else exit 4 (policy deferred, lock held, or unresponsive)
        CLI-->>Agent: exit 4
        Agent->>Agent: No rollback; increment blocked_count (phase = Blocked at max_blocked_retries)
    else exit 5 (invalid plan or manifest)
        CLI-->>Agent: exit 5
        Agent->>Agent: Stop without rollback (report InvalidPlanOrManifest)
    end
```

---

## 4. Agent State Machine

Source: [diagrams/04-state-machine.mmd](diagrams/04-state-machine.mmd)

This state diagram connects the five persisted `AgentPhase` values written to `state.json` (`Idle`, `Staged`, `RolledBack`, `Blocked`, `Failed`) with the transient in-flight phases (`Checking`, `Verifying`, `Installing`). It shows how failed tags stay excluded from automatic retries until `clear-failed <tag>` or `adopt`, and why `Failed` terminates with exit code `70` so systemd stops restart-looping.

```mermaid
stateDiagram-v2
    [*] --> Idle : initial state or adopt

    Idle --> Checking : poll tick (run) or apply with nothing staged
    Checking --> Idle : 304 (no candidate), up to date, refused, or skipped failed_tag
    Checking --> Verifying : candidate downloaded (200 or reused 304)
    Verifying --> Idle : verification failed (ETag NOT stored) or refused by decision table
    Verifying --> Staged : verified and ProceedToUpdate (assets staged atomically)
    Checking --> Blocked : unresponsive/CLI error reaches max_blocked_retries
    Verifying --> Blocked : unresponsive/CLI error reaches max_blocked_retries

    Staged --> Installing : manual apply (confirmed or --yes) or auto mode [unverified on HW]
    Staged --> Idle : board already running staged tag
    Staged --> Staged : user declines prompt or gate.command returns non-zero

    Installing --> Idle : stakhal-cli exit 0 (last_good updated, staged cleared)
    Installing --> Blocked : exit 4 reaches max_blocked_retries
    Installing --> Staged : exit 4 below max_blocked_retries or exit 5 (invalid plan/manifest)
    Installing --> RolledBack : exit 2 or 3, rollback succeeds (tag added to failed_tags) [unverified on HW]
    Installing --> Failed : exit 2 or 3, rollback fails or no last_good (exit 70) [unverified on HW]

    RolledBack --> Checking : next poll tick (failed tag is never auto-retried)
    RolledBack --> Idle : clear-failed <tag> or adopt

    Blocked --> Idle : clear-failed <tag> or adopt
    Blocked --> Installing : operator runs apply (manual override after review)

    Failed --> [*] : terminal exit 70 (systemd RestartPreventExitStatus=70; manual adopt required)

    note right of Checking
        Persisted AgentPhase values:
        Idle, Staged, RolledBack, Blocked, Failed.
        Transient in-flight phases:
        Checking, Verifying, Installing.
    end note
```

---

## 5. Trust and Safety Boundaries

Source: [diagrams/05-trust-and-safety.mmd](diagrams/05-trust-and-safety.mmd)

This diagram separates untrusted network/release inputs from the admin-owned trust root under `/etc/stakhal-agent/`, the `stakhal-agent` process running as `nest`, and the `stakhal-cli` hardware boundary. All release content is treated strictly as data, signature verification runs before manifest parsing, serial writes are restricted to `STOP`/`BUILD`/`STAGE`/`POS`, flashing holds `/run/lock/stakhal-flash.lock`, defaults keep `manual` mode and `replace_dev_builds = false`, and the agent never commands hardware motion.

```mermaid
flowchart LR
    subgraph UNTRUSTED["Untrusted Zone (Network & Release Assets)"]
        NET["GitHub Releases over HTTPS"]
        DATA["Release content treated as DATA ONLY<br/>(manifest.json, .minisig, firmware.bin;<br/>no code or scripts executed)"]
        NET --> DATA
    end

    subgraph ROOT_TRUST["Trust Root (Admin-Owned /etc)"]
        PK["Pinned public key<br/>/etc/stakhal-agent/minisign.pub<br/>(PLACEHOLDER refused on install & start)"]
        CFG["/etc/stakhal-agent/config.toml<br/>(mode = manual, allow_downgrade = false,<br/>replace_dev_builds = false, require_last_good = true)"]
    end

    subgraph AGENT["stakhal-agent Boundary (Service User: nest)"]
        ALLOW["HTTPS allowlist only<br/>(api.github.com, github.com,<br/>objects.githubusercontent.com,<br/>release-assets.githubusercontent.com)<br/>No disallowed redirects"]
        VERIFY["Verify minisign signature BEFORE<br/>parsing manifest.json;<br/>enforce mcu, preset, size & SHA-256<br/>(max manifest 64 KiB, sig 4 KiB, fw 512 KiB)"]
        POLICY["Safety policy & gate<br/>- Never moves hardware<br/>- Manual mode by default<br/>- apply refuses non-TTY without --yes<br/>- gate.command argv (no shell)"]
        STATE["Atomic state & rollback image<br/>/var/lib/stakhal-agent/<br/>- state.json (fsync + rename + dir fsync)<br/>- last-good/tag/firmware.bin"]
    end

    subgraph CLI["stakhal-cli Hardware Boundary"]
        LOCK["Exclusive flock<br/>/run/lock/stakhal-flash.lock"]
        SALLOW["Serial write allowlist<br/>(STOP, BUILD, STAGE, POS)"]
        FLASH["SWD flasher (st-flash)<br/>+ post-flash BUILD verification<br/>[unverified on HW]"]
    end

    subgraph HW["STM32F446 Target"]
        MCU["STM32 Flash (0x08000000)<br/>& UART3 (/dev/serial0)"]
    end

    DATA -->|"streaming download"| ALLOW
    ALLOW --> VERIFY
    PK -.->|"read-only trust anchor"| VERIFY
    CFG -.->|"policy rules"| POLICY
    VERIFY --> POLICY
    POLICY -->|"stage & keep rollback copy"| STATE
    POLICY -->|"delegate flash [unverified on HW]"| LOCK
    STATE -.->|"rollback image [unverified on HW]"| LOCK
    LOCK --> SALLOW
    SALLOW --> FLASH
    FLASH --> MCU

    subgraph LEGEND["Legend"]
        L1["Verified on Pi 4 (Dec 2026): pinned key, tamper rejection exit 2, HTTPS check"]
        L2["Unverified on HW: live flash lock/allowlist run, rollback, systemd hardening"]
    end

    style L1 fill:#e6f4ea,stroke:#137333,color:#137333
    style L2 fill:#fef7e0,stroke:#b06000,color:#b06000
    style UNTRUSTED fill:#fce8e6,stroke:#c5221f,color:#202124
    style ROOT_TRUST fill:#e8f0fe,stroke:#1a73e8,color:#202124
    style FLASH fill:#fef7e0,stroke:#b06000,color:#202124
```

---

## 6. Hardware Setups

Source: [diagrams/06-hardware-setups.mmd](diagrams/06-hardware-setups.mmd)

This diagram compares the two hardware topologies: **Setup A** (current Nucleo-F446RE prototype wired to the Raspberry Pi 4 via ST-Link USB plus GPIO14/GPIO15 jumpers to USART3 `PC11`/`PC10`, with the optional BOOT0/NRST UART bootloader path marked as not used for OTA) and **Setup B** (planned custom PCB connecting Pi serial to USART2 on `J10` and bit-banged `openocd-gpio` SWD on GPIO22/GPIO23/GPIO6 to `J11`, marked as planned and unverified on a real target).

```mermaid
flowchart LR
    subgraph SETUP_A["Setup A: Current Prototype (Nucleo + Raspberry Pi 4)"]
        PI_A["Raspberry Pi 4"]
        NUCLEO["Nucleo-F446RE<br/>(STM32F446RET6)"]
        STLINK["On-board ST-Link<br/>(USB)"]
        UART_BL["Optional BOOT0 / NRST wires<br/>& UART bootloader (stm32flash)<br/>(not used for OTA, flaky on the bare board)"]

        PI_A <-->|"ST-Link USB cable<br/>(power, SWD flashing via st-flash,<br/>USART2 virtual COM)"| STLINK
        STLINK <-->|"SWD + power + VCP"| NUCLEO
        PI_A <-->|"Jumper wires (/dev/serial0, 115200 8N1)<br/>GPIO14 TXD -> USART3 PC11 RX<br/>GPIO15 RXD <- USART3 PC10 TX<br/>(command link & BUILD banner)"| NUCLEO
        PI_A -.->|"not used for OTA"| UART_BL
        UART_BL -.->|"flaky on bare board"| NUCLEO
    end

    subgraph SETUP_B["Setup B: Planned Custom PCB (planned, config parses, not verified on a real target)"]
        PI_B["Raspberry Pi 4"]
        J10["Header J10<br/>(USART2)"]
        J11["Header J11<br/>(SWD)"]
        PCB_MCU["Custom PCB<br/>STM32F446RET6"]

        PI_B <-->|"Serial (/dev/serial0, 115200 8N1)<br/>GPIO14 TXD / GPIO15 RXD"| J10
        J10 <-->|"USART2"| PCB_MCU
        PI_B <-->|"openocd-gpio (linuxgpiod bit-banged SWD)<br/>GPIO22 -> SWCLK<br/>GPIO23 <-> SWDIO<br/>GPIO6 -> NRST"| J11
        J11 <-->|"SWD + SRST"| PCB_MCU
    end

    subgraph LEGEND["Legend"]
        L1["Solid arrow: active OTA wiring (flash step itself unverified on HW)"]
        L2["Dashed arrow: optional / not used for OTA"]
        L3["Setup B: planned, config parses, not verified on a real target"]
    end

    style L1 fill:#e6f4ea,stroke:#137333,color:#137333
    style L2 fill:#f1f3f4,stroke:#5f6368,color:#5f6368
    style L3 fill:#fef7e0,stroke:#b06000,color:#b06000
    style UART_BL fill:#f1f3f4,stroke:#5f6868,stroke-dasharray:5 5,color:#5f6868
    style SETUP_B fill:#fef7e0,stroke:#b06000,color:#202124
```
