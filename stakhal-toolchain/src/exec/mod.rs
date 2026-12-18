pub mod executor;
pub mod fakes;
#[cfg(all(feature = "uart-bootloader", feature = "gpio-cdev"))]
pub mod gpio_backend;
pub mod lock;
#[cfg(feature = "serial")]
pub mod serial_backend;
pub mod serial_session;
pub mod traits;
pub mod types;

pub use executor::{execute_flash_plan, ExecEnv};
#[cfg(all(feature = "uart-bootloader", feature = "gpio-cdev"))]
pub use gpio_backend::{GpioCdevBackend, GpioLineMap};
pub use lock::{FlashLock, DEFAULT_FLASH_LOCK_PATH};
#[cfg(feature = "serial")]
pub use serial_backend::SerialportBackend;
pub use serial_session::SerialSession;
#[cfg(feature = "uart-bootloader")]
pub use traits::GpioBackend;
pub use traits::{split_command_output_lines, CommandRunner, RealCommandRunner, SerialBackend};
pub use types::{
    default_serial_allowlist, CancelToken, CommandExitStatus, EventSink, ExecError, ExecEvent,
    ExecReport, FnEventSink, GpioLevel, HookPhase, NoopEventSink, OutputStream, SerialDirection,
    SerialSettings, VecEventSink,
};
