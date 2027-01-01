pub mod backend;
pub mod capture;
#[cfg(not(feature = "stream-probe"))]
pub mod filter;
#[cfg(all(feature = "stream-probe", not(feature = "dual-probe")))]
#[path = "stream_probe.rs"]
pub mod filter;
pub mod node;
pub(crate) mod selective;
pub mod runtime;
pub mod sidechain;

pub use backend::PipeWireClient;

#[cfg(feature = "dual-probe")]
#[path = "dual.rs"]
pub mod filter;
