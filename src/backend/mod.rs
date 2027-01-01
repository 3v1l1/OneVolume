pub mod audio_processor;
pub mod events;
pub mod pipewire;
pub mod service;
pub mod multiband;

// Reference implementations retained for the offline regression suite.
// Live selection uses selective.py and the DSP runs in audio_processor.
#[cfg(test)]
mod detector;
#[cfg(test)]
mod dialogue;
#[cfg(test)]
mod leveler;
#[cfg(test)]
mod peak_limiter;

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
