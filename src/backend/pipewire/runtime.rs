use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::Receiver,
    },
};

use crate::backend::events::UiCommand;

pub type SharedRuntime = Rc<RefCell<Runtime>>;

// The routing worker owns the graph. This object only shares UI commands
// and the four atomic meter readings with the main-loop timer.
pub struct Runtime {
    command_receiver: Option<Receiver<UiCommand>>,
    audio_processor_loudness_telemetry: Option<Arc<AtomicU32>>,
    audio_processor_gain_telemetry: Option<Arc<AtomicU32>>,
    audio_processor_limiter_telemetry: Option<Arc<AtomicU32>>,
    audio_processor_output_telemetry: Option<Arc<AtomicU32>>,
}

impl Runtime {
    pub fn new(command_receiver: Receiver<UiCommand>) -> SharedRuntime {
        Rc::new(RefCell::new(Self {
            command_receiver: Some(command_receiver),
            audio_processor_loudness_telemetry: None,
            audio_processor_gain_telemetry: None,
            audio_processor_limiter_telemetry: None,
            audio_processor_output_telemetry: None,
        }))
    }

    pub fn take_command_receiver(&mut self) -> Option<Receiver<UiCommand>> {
        self.command_receiver.take()
    }

    pub fn set_audio_processor_telemetry(
        &mut self,
        loudness: Arc<AtomicU32>,
        gain: Arc<AtomicU32>,
        limiter: Arc<AtomicU32>,
        output: Arc<AtomicU32>,
    ) {
        self.audio_processor_loudness_telemetry = Some(loudness);
        self.audio_processor_gain_telemetry = Some(gain);
        self.audio_processor_limiter_telemetry = Some(limiter);
        self.audio_processor_output_telemetry = Some(output);
    }

    pub fn audio_processor_loudness_db(&self) -> f32 {
        self.audio_processor_loudness_telemetry
            .as_ref()
            .map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
            .unwrap_or(-100.0)
    }

    pub fn audio_processor_gain_db(&self) -> f32 {
        self.audio_processor_gain_telemetry
            .as_ref()
            .map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
            .unwrap_or(0.0)
    }

    pub fn audio_processor_limiter_gain_db(&self) -> f32 {
        self.audio_processor_limiter_telemetry
            .as_ref()
            .map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
            .unwrap_or(0.0)
    }

    pub fn audio_processor_output_db(&self) -> f32 {
        self.audio_processor_output_telemetry
            .as_ref()
            .map(|v| f32::from_bits(v.load(Ordering::Relaxed)))
            .unwrap_or(-100.0)
    }
}
