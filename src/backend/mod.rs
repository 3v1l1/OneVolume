pub mod audio_processor;
pub mod detector;
pub mod events;
pub mod leveler;
pub mod peak_limiter;
pub mod pipewire;
pub mod service;

pub mod dialogue;

pub mod multiband;

#[cfg(all(feature = "deep-filter-rt", feature = "ndarray"))]
pub mod neural;

#[cfg(all(feature = "deep-filter-rt", feature = "ndarray"))]
pub mod neural_balance;

#[cfg(all(feature = "deep-filter-rt", feature = "ndarray"))]
pub mod neural_engine;

#[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
pub mod neural_worker;

#[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
pub mod neural_stream;

pub(crate) mod loudness_meter;
