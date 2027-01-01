use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use pipewire as pw;

use super::selective;
use crate::backend::events::{LiveState, PipeWireEvent, UiCommand};

use super::runtime::{Runtime, SharedRuntime};

pub struct PipeWireClient {
    runtime: SharedRuntime,
    sender: Sender<PipeWireEvent>,
}

impl PipeWireClient {
    pub fn new(
        sender: Sender<PipeWireEvent>,
        command_receiver: Receiver<UiCommand>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        pw::init();

        println!("✓ PipeWire initialized");

        Ok(Self {
            runtime: Runtime::new(command_receiver),
            sender,
        })
    }

    pub fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        // Step 1: create the PipeWire main loop.
        let mainloop = match pw::main_loop::MainLoopRc::new(None) {
            Ok(value) => {
                println!("✓ PipeWire MainLoop created");
                value
            }
            Err(err) => {
                eprintln!("❌ PipeWire MainLoop creation failed: {err:?}");
                return Err(err.into());
            }
        };

        // Step 2: create the PipeWire context.
        let context = match pw::context::ContextRc::new(&mainloop, None) {
            Ok(value) => {
                println!("✓ PipeWire Context created");
                value
            }
            Err(err) => {
                eprintln!("❌ PipeWire Context creation failed: {err:?}");
                return Err(err.into());
            }
        };

        // Step 3: connect the context to the PipeWire daemon.
        let core = match context.connect_rc(None) {
            Ok(value) => {
                println!("✓ Connected to PipeWire");
                value
            }
            Err(err) => {
                eprintln!("❌ PipeWire core connection failed: {err:?}");
                return Err(err.into());
            }
        };

        // Prototype sample-level filter. It is intentionally kept alive
        // for the lifetime of the PipeWire event loop.
        let audio_loudness_telemetry =
            std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0.0f32.to_bits()));
        let audio_gain_telemetry =
            std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0.0f32.to_bits()));
        let audio_limiter_telemetry =
            std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0.0f32.to_bits()));
        let audio_output_telemetry =
            std::sync::Arc::new(std::sync::atomic::AtomicU32::new((-100.0f32).to_bits()));
        let audio_enabled = Arc::new(AtomicBool::new(true));
        #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
        let neural_telemetry = Arc::new(
            std::array::from_fn::<_, 12, _>(|_| 
                std::sync::atomic::AtomicU64::new(0)
            )
        );

        let _prototype_filter = match super::filter::PrototypeFilter::new(
            &mainloop,
            #[cfg(feature = "stream-probe")]
            &core,
            std::sync::Arc::clone(&audio_loudness_telemetry),
            std::sync::Arc::clone(&audio_gain_telemetry),
            std::sync::Arc::clone(&audio_limiter_telemetry),
            std::sync::Arc::clone(&audio_output_telemetry),
            Arc::clone(&audio_enabled),
            #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
            Arc::clone(&neural_telemetry),
        ) {
            Ok(filter) => {
                println!("✓ OneVolume prototype filter created");
                filter
            }
            Err(err) => {
                eprintln!("❌ OneVolume prototype filter creation failed: {err}");
                return Err(err.into());
            }
        };

        self.runtime.borrow_mut().set_audio_processor_telemetry(
            std::sync::Arc::clone(&audio_loudness_telemetry),
            std::sync::Arc::clone(&audio_gain_telemetry),
            std::sync::Arc::clone(&audio_limiter_telemetry),
            std::sync::Arc::clone(&audio_output_telemetry),
        );

        selective::start()?;

        // Handle UI commands and publish live state from the normal
        // PipeWire main-loop thread. The real-time audio callback is
        // intentionally kept free of channel polling/UI work.
        let command_receiver = self
            .runtime
            .borrow_mut()
            .take_command_receiver()
            .expect("PipeWire command receiver already taken");

        let runtime_for_timer = self.runtime.clone();
        let sender_for_timer = self.sender.clone();
        let enabled_for_timer = Arc::clone(&audio_enabled);
        let diagnostic_tick = std::cell::Cell::new(0u32);
        let output_core = core.clone();
        let output = std::cell::RefCell::new(selective::Output::default());
        let loop_pulse = selective::main_loop_watch();
        // The queue and PipeWire objects stay on this thread. Only formatted
        // text crosses to the logger. Discard diagnostics if the pipe is full.
        let (diag_tx,diag_rx)=std::sync::mpsc::sync_channel::<(String,bool)>(4);
        std::thread::spawn(move || {
            use std::io::Write;
            for (line,meter) in diag_rx {
                if writeln!(std::io::stderr(),"{line}").is_err() { break; }
                if meter { crate::backend::loudness_meter::report_latest(); }
            }
        });
        let _state_timer = mainloop.loop_().add_timer(move |_| {
            let _ = loop_pulse.try_send(());
            while let Ok(command) = command_receiver.try_recv() {
                match command {
                    UiCommand::SetEnabled(new_enabled) => {
                        enabled_for_timer.store(new_enabled, Ordering::Relaxed);
                        selective::enable(new_enabled);

                        let _ = diag_tx.try_send((format!("USER TOGGLE: enabled={new_enabled}"),false));
                    }
                }
            }

            let enabled = enabled_for_timer.load(Ordering::Relaxed);
            let runtime = runtime_for_timer.borrow();
            let report = selective::state();
            output.borrow_mut().update(&output_core, &report);
            let current_app = report.detected;
            let active_stream_count = report.count;

            // Periodic audio diagnostics, off the real-time audio thread.
            // This timer already fires every 500ms; print on every 4th
            // tick (~2s) instead of adding a second timer.
            diagnostic_tick.set(diagnostic_tick.get().wrapping_add(1));
            if diagnostic_tick.get() % 4 == 0 {
                #[cfg(feature = "dual-probe")]
                let _ = diag_tx.try_send((_prototype_filter.report(),false));
                let line = format!(
                    "📊 input={:.2} dB  output={:.2} dB  gain={:+.2} dB  limiter={:+.2} dB",
                    runtime.audio_processor_loudness_db(),
                    runtime.audio_processor_output_db(),
                    if enabled { runtime.audio_processor_gain_db() } else { 0.0 },
                    if enabled { runtime.audio_processor_limiter_gain_db() } else { 0.0 },
                );
                let _ = diag_tx.try_send((line,enabled));

                #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
                {
                    let stats = neural_telemetry.each_ref()
                        .map(|counter| counter.load(Ordering::Relaxed));

                    let _ = diag_tx.try_send((format!(
                        "NEURAL submitted={} received={} dropped={} fallback={} disabled={}",
                        stats[0], stats[1], stats[2], stats[3],
                        stats[4] != 0,
                    ),false));

                    if stats[5] > 0 {
                        let speech = f32::from_bits(stats[6] as u32);
                        let background = f32::from_bits(stats[7] as u32);
                        let correction = f32::from_bits(stats[8] as u32);

                        let before = background - speech;
                        let after = before - 2.0 * correction;

                        let _ = diag_tx.try_send((format!(
                            "BALANCE speech_est={:+.2} dBFS background_est={:+.2} dBFS speech_gain={:+.2} dB background_gain={:+.2} dB estimated_gap={:+.2}->{:+.2} dB processed={} eligible={} boosted={} attenuated={}",
                            speech, background,
                            correction, -correction,
                            before, after,
                            stats[5], stats[9],
                            stats[10], stats[11],
                        ),false));
                    }
                }
            }

            let state = LiveState {
                capture_running: active_stream_count > 0,
                route_ready: report.ready,
                worker_online: report.online,
                current_app,
                active_stream_count,
                loudness_db: runtime.audio_processor_loudness_db(),
                gain_db: if enabled {
                    runtime.audio_processor_gain_db()
                } else {
                    0.0
                },
                enabled,
            };

            let _ = sender_for_timer.send(PipeWireEvent::ControlStateUpdate(state));
        });

        _state_timer
            .update_timer(
                Some(Duration::from_millis(500)),
                Some(Duration::from_millis(500)),
            )
            .into_result()?;

        // Step 6: wait for the initial registry synchronization.
        let pending = core.sync(0)?;

        let sender_for_sync = self.sender.clone();

        let _listener = core
            .add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    println!(
                        "✓ Initial sync complete — OneVolume is now watching for supported apps"
                    );

                    // Notify GTK that PipeWire is genuinely connected
                    // and the initial registry sync has completed.
                    let _ = sender_for_sync.send(PipeWireEvent::Connected);
                }
            })
            .register();

        // Keep the PipeWire event loop alive for the lifetime of OneVolume.
        mainloop.run();

        Ok(())
    }
}
