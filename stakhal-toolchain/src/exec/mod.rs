pub mod executor;
pub mod fakes;
pub mod lock;
pub mod serial_session;
pub mod traits;
pub mod types;

pub use executor::{execute_flash_plan, ExecEnv};
pub use lock::{FlashLock, DEFAULT_FLASH_LOCK_PATH};
pub use serial_session::SerialSession;
#[cfg(feature = "uart-bootloader")]
pub use traits::GpioBackend;
pub use traits::{CommandRunner, RealCommandRunner, SerialBackend};
pub use types::{
    default_serial_allowlist, CancelToken, CommandExitStatus, EventSink, ExecError, ExecEvent,
    ExecReport, FnEventSink, GpioLevel, HookPhase, NoopEventSink, OutputStream, SerialDirection,
    SerialSettings, VecEventSink,
};
