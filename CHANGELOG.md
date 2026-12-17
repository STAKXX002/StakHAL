# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Ecosystem-agnostic adapter architecture in `stakhal-core::adapter`: `ProjectAdapter`, `AdapterRegistry` (with ranked `Confidence` and explicit `DetectionOutcome::Ambiguous` tie reporting), pure-data `CommandSpec`, `BuildPlan`, `FlashPlan` (`Step::{Command, Gpio, Delay, SerialConfig, SerialSend, ExpectSerial}`), and `validate_flash_plan`.
- `Stm32CubeAdapter` wrapping existing target detection, `.ioc` + source IR loading, golden-tested SWD (`st-flash`) and Make/CMake/Ninja build plans, plus a validated `uart-bootloader` (`stm32flash`) flash plan.
- Firmware boot banner classifier (`classify_banner` -> `BannerKind::{Release, Dev, Dirty, Unknown}`).
- Optional per-repository `stakhal.toml` manifest parser, typed `ManifestValidationError` checks (`EmptyProgram`, `NonexistentAbsolutePath`, `InvalidRegex`, `UnknownAdapter`, `DuplicateGpioLine`, `MissingUartBootloaderField`), unknown-key warnings, precedence resolution, and documented [examples/stakhal.toml](examples/stakhal.toml).
- UI integration displaying detected adapter + confidence badge in the main status bar and showing a headless-agent required message for non-command flash plans (such as `uart-bootloader`).

## [0.6.0] - 2026-12-11
# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Ecosystem-agnostic adapter architecture in `stakhal-core::adapter`: `ProjectAdapter`, `AdapterRegistry` (with ranked `Confidence` and explicit `DetectionOutcome::Ambiguous` tie reporting), pure-data `CommandSpec`, `BuildPlan`, `FlashPlan` (`Step::{Command, Gpio, Delay, SerialConfig, SerialSend, ExpectSerial}`), and `validate_flash_plan`.
- `Stm32CubeAdapter` wrapping existing target detection, `.ioc` + source IR loading, golden-tested SWD (`st-flash`) and Make/CMake/Ninja build plans, plus a validated `uart-bootloader` (`stm32flash`) flash plan.
- Firmware boot banner classifier (`classify_banner` -> `BannerKind::{Release, Dev, Dirty, Unknown}`).
- Optional per-repository `stakhal.toml` manifest parser, typed `ManifestValidationError` checks (`EmptyProgram`, `NonexistentAbsolutePath`, `InvalidRegex`, `UnknownAdapter`, `DuplicateGpioLine`, `MissingUartBootloaderField`), unknown-key warnings, precedence resolution, and documented [examples/stakhal.toml](examples/stakhal.toml).
- UI integration displaying detected adapter + confidence badge in the main status bar and showing a headless-agent required message for non-command flash plans (such as `uart-bootloader`).

## [0.6.0] - 2026-12-11

### Added
- End-to-end Git branch, commit, and dirty-tree awareness across `stakhal-core::source::git_info` (`GitContext`, `read_git_context`, `list_local_branches`) supporting branches, detached `HEAD`, subdirectories, and linked worktrees.
- Header Git status badge (branch, short hash, ahead/behind, dirty flag, distinct detached-HEAD indicator), stale-branch reload banner, and pre-build/pre-flash Git divergence checks running asynchronously off the GTK main thread.
- Extended `stakhal_build_info.h` template macros (`STAKHAL_BUILD_BRANCH`, `STAKHAL_BUILD_COMMIT`, `STAKHAL_BUILD_DIRTY`, `STAKHAL_BUILD_DETACHED`) alongside backward-compatible `AA_BUILD_HASH` and `STAKHAL_BUILD_HASH` macros.
- Pre-build and pre-flash Git console banners, non-blocking `Build & Flash` confirmation dialog on dirty trees or detached `HEAD`, and Serial Monitor boot-banner vs. build Git context match/mismatch status.
- Safe header branch switcher dropdown with dirty-tree refusal guard (never uses `--force` or auto-stash) and per-project last branch persistence with validation in `AppConfig`.

## [0.5.0] - 2026-12-04

### Added
- Hardware-in-the-Loop (HIL) Endurance Soak Test Runner (`stakhal-ui/src/toolchain/hil_runner.rs`) supporting repeatable multi-iteration command sequences gated on firmware FSM state transitions (`WaitForState`), serial output matches (`WaitForMatch`), or fixed delays (`FixedDelayMs`) with optional dwell windows.
- Continuous fault detection during active endurance runs: RX fault keyword matching, fault state detection, unexpected boot banner reset guard, per-step timeouts, and serial disconnect handling, automatically halting execution and transmitting the configured emergency stop command (`STOP`).
- Collapsible right-hand Endurance drawer in Serial Monitor aligned with the serial console layout, featuring sequence builder/reordering, per-step `min/avg/max` timing telemetry, clipboard summary reports, and a full-console `EMERGENCY STOP` overlay while active.
- Table-driven enum state machine discovery and command table initializer parsing in `stakhal-core`.
- Light Stage UI skin (`Palette` tokens, staggered per-element color-morph transition, header shimmer strip, diagram node ribbons, and hover easing).

### Fixed
- Deterministic declaration-order tie-breaking for state machine lane layouts (`f48ee82`).

## [0.4.1] - 2026-11-08

### Added
- Support for target codebase AA_NS_STM32 (4-axis STM32F446 platform).
- Target abstraction trait and struct in stakhal-core::target.
- Automatic target detection from project directory layout and build system artifacts.
- Command-line interface flags --target <NAME>, --list-targets, and --help in stakhal-ui.
- Target-specific stakhal_build_info.h template rendering with backward-compatible macro support (AA_BUILD_HASH and STAKHAL_BUILD_HASH).
- Target configuration in AppConfig schema with field-identifying validation error reporting.
- Serial monitor boot banner matching for both STAKHAL_BUILD: and AA_BUILD: streams.
- Golden-file and regression guard integration tests.

### Changed
- Refactored build info header generation out of inline strings into the target module.
- README documents the verified toolchain (Rust 1.97.1). No minimum supported Rust version is declared.

### Fixed
- Cargo.lock was out of sync with the 0.4.0 manifests, which broke cargo build --locked.
- Clippy lints that fail -D warnings on current toolchains, and rustfmt drift across the workspace.
- Tests no longer depend on machine-specific paths. Tests that use external projects are enabled through STAKHAL_TEST_AA_NS_STM_PORT, STAKHAL_TEST_AA_NS_STM32 and STAKHAL_TEST_CMAKE_CONFIGURE.
- The .ioc parser dropped pins whose CubeMX name carries a function suffix (PA0-WKUP, PH0-OSC_IN, PH1-OSC_OUT).
- Pin-to-module detection matches adjacent (GPIOx, GPIO_PIN_n) pairs in source. Pins addressed through raw port and pin tables are now assigned to their module, and unrelated pins are no longer assigned because the port and pin identifiers appear separately in a file.
- IWDG and WWDG are listed as peripherals, the CubeMX GPIO.groupedBy UI key no longer appears as a GPIO peripheral, and peripheral mode is derived from pin-level mode keys.

## [0.4.0] - 2026-11-02

### Added
- Multi-machine application state visualizer with Sugiyama swimlane layout.
- Nucleo board connector pinout inspector with interactive module filtering.
- Traceability build hash insertion and serial monitor integration.
### Added
- End-to-end Git branch, commit, and dirty-tree awareness across `stakhal-core::source::git_info` (`GitContext`, `read_git_context`, `list_local_branches`) supporting branches, detached `HEAD`, subdirectories, and linked worktrees.
- Header Git status badge (branch, short hash, ahead/behind, dirty flag, distinct detached-HEAD indicator), stale-branch reload banner, and pre-build/pre-flash Git divergence checks running asynchronously off the GTK main thread.
- Extended `stakhal_build_info.h` template macros (`STAKHAL_BUILD_BRANCH`, `STAKHAL_BUILD_COMMIT`, `STAKHAL_BUILD_DIRTY`, `STAKHAL_BUILD_DETACHED`) alongside backward-compatible `AA_BUILD_HASH` and `STAKHAL_BUILD_HASH` macros.
- Pre-build and pre-flash Git console banners, non-blocking `Build & Flash` confirmation dialog on dirty trees or detached `HEAD`, and Serial Monitor boot-banner vs. build Git context match/mismatch status.
- Safe header branch switcher dropdown with dirty-tree refusal guard (never uses `--force` or auto-stash) and per-project last branch persistence with validation in `AppConfig`.

## [0.5.0] - 2026-12-04

### Added
- Hardware-in-the-Loop (HIL) Endurance Soak Test Runner (`stakhal-ui/src/toolchain/hil_runner.rs`) supporting repeatable multi-iteration command sequences gated on firmware FSM state transitions (`WaitForState`), serial output matches (`WaitForMatch`), or fixed delays (`FixedDelayMs`) with optional dwell windows.
- Continuous fault detection during active endurance runs: RX fault keyword matching, fault state detection, unexpected boot banner reset guard, per-step timeouts, and serial disconnect handling, automatically halting execution and transmitting the configured emergency stop command (`STOP`).
- Collapsible right-hand Endurance drawer in Serial Monitor aligned with the serial console layout, featuring sequence builder/reordering, per-step `min/avg/max` timing telemetry, clipboard summary reports, and a full-console `EMERGENCY STOP` overlay while active.
- Table-driven enum state machine discovery and command table initializer parsing in `stakhal-core`.
- Light Stage UI skin (`Palette` tokens, staggered per-element color-morph transition, header shimmer strip, diagram node ribbons, and hover easing).

### Fixed
- Deterministic declaration-order tie-breaking for state machine lane layouts (`f48ee82`).

## [0.4.1] - 2026-11-08

### Added
- Support for target codebase AA_NS_STM32 (4-axis STM32F446 platform).
- Target abstraction trait and struct in stakhal-core::target.
- Automatic target detection from project directory layout and build system artifacts.
- Command-line interface flags --target <NAME>, --list-targets, and --help in stakhal-ui.
- Target-specific stakhal_build_info.h template rendering with backward-compatible macro support (AA_BUILD_HASH and STAKHAL_BUILD_HASH).
- Target configuration in AppConfig schema with field-identifying validation error reporting.
- Serial monitor boot banner matching for both STAKHAL_BUILD: and AA_BUILD: streams.
- Golden-file and regression guard integration tests.

### Changed
- Refactored build info header generation out of inline strings into the target module.
- README documents the verified toolchain (Rust 1.97.1). No minimum supported Rust version is declared.

### Fixed
- Cargo.lock was out of sync with the 0.4.0 manifests, which broke cargo build --locked.
- Clippy lints that fail -D warnings on current toolchains, and rustfmt drift across the workspace.
- Tests no longer depend on machine-specific paths. Tests that use external projects are enabled through STAKHAL_TEST_AA_NS_STM_PORT, STAKHAL_TEST_AA_NS_STM32 and STAKHAL_TEST_CMAKE_CONFIGURE.
- The .ioc parser dropped pins whose CubeMX name carries a function suffix (PA0-WKUP, PH0-OSC_IN, PH1-OSC_OUT).
- Pin-to-module detection matches adjacent (GPIOx, GPIO_PIN_n) pairs in source. Pins addressed through raw port and pin tables are now assigned to their module, and unrelated pins are no longer assigned because the port and pin identifiers appear separately in a file.
- IWDG and WWDG are listed as peripherals, the CubeMX GPIO.groupedBy UI key no longer appears as a GPIO peripheral, and peripheral mode is derived from pin-level mode keys.

## [0.4.0] - 2026-11-02

### Added
- Multi-machine application state visualizer with Sugiyama swimlane layout.
- Nucleo board connector pinout inspector with interactive module filtering.
- Traceability build hash insertion and serial monitor integration.
