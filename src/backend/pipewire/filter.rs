#![allow(unsafe_code)]

use std::ffi::CString;
use std::io::Write;
use std::os::raw::{c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use pipewire::main_loop::MainLoopRc;

use crate::backend::audio_processor::AudioProcessor;

#[repr(C)]
struct PwFilterEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void)>,
    process: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
    command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
}

type PwFilter = c_void;
type PwFilterPort = c_void;

unsafe extern "C" {
    fn pw_filter_new_simple(
        loop_: *mut c_void,
        name: *const c_char,
        props: *mut c_void,
        events: *const PwFilterEvents,
        data: *mut c_void,
    ) -> *mut PwFilter;

    fn pw_filter_destroy(filter: *mut PwFilter);

    fn pw_properties_new(args: *const c_char, ...) -> *mut c_void;

    fn pw_properties_set(props: *mut c_void, key: *const c_char, value: *const c_char) -> i32;

    fn pw_properties_free(props: *mut c_void);

    fn pw_filter_add_port(
        filter: *mut PwFilter,
        direction: i32,
        flags: u32,
        port_data_size: usize,
        props: *mut c_void,
        params: *const *const c_void,
        n_params: u32,
    ) -> *mut PwFilterPort;

    fn pw_filter_connect(
        filter: *mut PwFilter,
        flags: u32,
        params: *const *const c_void,
        n_params: u32,
    ) -> i32;

    fn pw_filter_update_params(
        filter: *mut PwFilter,
        port_data: *mut PwFilterPort,
        params: *const *const c_void,
        n_params: u32,
    ) -> i32;

    fn pw_filter_set_active(filter: *mut PwFilter, active: bool) -> i32;

    fn pw_filter_get_dsp_buffer(port_data: *mut PwFilterPort, n_samples: u32) -> *mut c_void;
}

const PW_DIRECTION_INPUT: i32 = 0;
const PW_DIRECTION_OUTPUT: i32 = 1;

const PW_FILTER_PORT_FLAG_MAP_BUFFERS: u32 = 1 << 0;
const PW_FILTER_FLAG_RT_PROCESS: u32 = 1 << 2;

const CAPTURE_NAME: &str = "OneVolume Input";
const PLAYBACK_NAME: &str = "OneVolume Output";

const RING_CAPACITY: usize = 48_000;

struct AudioRing {
    left: Box<[std::cell::UnsafeCell<f32>; RING_CAPACITY]>,
    right: Box<[std::cell::UnsafeCell<f32>; RING_CAPACITY]>,
    write: AtomicUsize,
    read: AtomicUsize,
}

impl AudioRing {
    fn new() -> Self {
        Self {
            left: Box::new(std::array::from_fn(|_| std::cell::UnsafeCell::new(0.0))),
            right: Box::new(std::array::from_fn(|_| std::cell::UnsafeCell::new(0.0))),
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        }
    }

    fn push(&self, left: &[f32], right: &[f32]) {
        let mut write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);

        let available = RING_CAPACITY - write.wrapping_sub(read).min(RING_CAPACITY);
        let count = left.len().min(right.len()).min(available);

        for i in 0..count {
            let index = write % RING_CAPACITY;

            unsafe {
                self.left[index].get().write(left[i]);
                self.right[index].get().write(right[i]);
            }

            write = write.wrapping_add(1);
        }

        self.write.store(write, Ordering::Release);
    }

    fn pop(&self, left: &mut [f32], right: &mut [f32]) -> usize {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);

        let available = write.wrapping_sub(read).min(RING_CAPACITY);
        let count = left.len().min(right.len()).min(available);

        for i in 0..count {
            let index = read.wrapping_add(i) % RING_CAPACITY;

            unsafe {
                left[i] = *self.left[index].get();
                right[i] = *self.right[index].get();
            }
        }

        self.read.store(read.wrapping_add(count), Ordering::Release);

        count
    }
}

unsafe impl Send for AudioRing {}
unsafe impl Sync for AudioRing {}

struct CaptureData {
    input_fl: *mut PwFilterPort,
    input_fr: *mut PwFilterPort,
    ring: Arc<AudioRing>,
}

struct PlaybackData {
    output_fl: *mut PwFilterPort,
    output_fr: *mut PwFilterPort,
    ring: Arc<AudioRing>,
    input_observer: crate::backend::loudness_meter::InputObserver,
    resume_trial: bool,
    processor: AudioProcessor,
    processor_rate: f32,
    #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
    neural_stream: Option<crate::backend::neural_stream::NeuralStream>,
    #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
    neural_telemetry: Arc<[std::sync::atomic::AtomicU64; 12]>,
    loudness_telemetry: Arc<AtomicU32>,
    gain_telemetry: Arc<AtomicU32>,
    limiter_telemetry: Arc<AtomicU32>,
    output_telemetry: Arc<AtomicU32>,
    enabled: Arc<AtomicBool>,
}

#[allow(clippy::needless_return)]
static CAPTURE_PROCESS_SEEN: std::sync::Once = std::sync::Once::new();

unsafe extern "C" fn capture_process(data: *mut c_void, position: *mut c_void) {
    CAPTURE_PROCESS_SEEN.call_once(|| {
        eprintln!("🔎 OneVolume capture process() fired");
        let _ = std::io::stderr().flush();
    });
    if data.is_null() || position.is_null() {
        return;
    }

    let data = unsafe { &*(data as *const CaptureData) };


    let position = unsafe { &*(position as *const libspa_sys::spa_io_position) };
    let n_samples = match u32::try_from(position.clock.duration) {
        Ok(n) => n,
        Err(_) => return,
    };

    if n_samples == 0 || data.input_fl.is_null() || data.input_fr.is_null() {
        return;
    }

    let left = unsafe { pw_filter_get_dsp_buffer(data.input_fl, n_samples) };
    let right = unsafe { pw_filter_get_dsp_buffer(data.input_fr, n_samples) };

    if left.is_null() || right.is_null() {
        return;
    }

    let left = left as *const f32;
    let right = right as *const f32;
    let sample_count = n_samples as usize;

    let left = unsafe { std::slice::from_raw_parts(left, sample_count) };
    let right = unsafe { std::slice::from_raw_parts(right, sample_count) };

    static CAPTURE_RMS_LOGGED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    let rms_db = |buf: &[f32]| {
        let sum_sq: f32 = buf.iter().map(|s| s * s).sum();
        20.0 * (sum_sq / buf.len().max(1) as f32).sqrt().max(1e-9).log10()
    };
    let in_rms_db = rms_db(left).max(rms_db(right));
    if in_rms_db > -50.0 && !CAPTURE_RMS_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("🔬 capture input RMS: {in_rms_db:.2} dB (n_samples={sample_count})");
        let _ = std::io::stderr().flush();
    }

    data.ring.push(left, right);
}

static PLAYBACK_PROCESS_SEEN: std::sync::Once = std::sync::Once::new();

unsafe extern "C" fn playback_process(data: *mut c_void, position: *mut c_void) {
    PLAYBACK_PROCESS_SEEN.call_once(|| {
        eprintln!("🔎 OneVolume playback process() fired");
        let _ = std::io::stderr().flush();
    });
    if data.is_null() || position.is_null() {
        return;
    }

    let data = unsafe { &mut *(data as *mut PlaybackData) };


    let position = unsafe { &*(position as *const libspa_sys::spa_io_position) };
    let n_samples = match u32::try_from(position.clock.duration) {
        Ok(n) => n,
        Err(_) => return,
    };

    if n_samples == 0 || data.output_fl.is_null() || data.output_fr.is_null() {
        return;
    }

    let left = unsafe { pw_filter_get_dsp_buffer(data.output_fl, n_samples) };
    let right = unsafe { pw_filter_get_dsp_buffer(data.output_fr, n_samples) };

    if left.is_null() || right.is_null() {
        return;
    }

    let left = left as *mut f32;
    let right = right as *mut f32;
    let sample_count = n_samples as usize;

    let left = unsafe { std::slice::from_raw_parts_mut(left, sample_count) };
    let right = unsafe { std::slice::from_raw_parts_mut(right, sample_count) };

    left.fill(0.0);
    right.fill(0.0);

    data.ring.pop(left, right);

    static PLAYBACK_RMS_LOGGED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    let rms_db = |buf: &[f32]| {
        let sum_sq: f32 = buf.iter().map(|s| s * s).sum();
        20.0 * (sum_sq / buf.len().max(1) as f32).sqrt().max(1e-9).log10()
    };
    let pre_gain_db = rms_db(left).max(rms_db(right));
    let should_log = pre_gain_db > -50.0
        && !PLAYBACK_RMS_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed);

    // Publish the actual pre-DSP RMS for the UI/backend.
    // Store dB as bits so the RT callback only performs an atomic store.
    data.loudness_telemetry
        .store(pre_gain_db.to_bits(), Ordering::Relaxed);

    // Adapt DSP timing to the current PipeWire graph rate.
    let rate_num = position.clock.rate.num;
    let rate_denom = position.clock.rate.denom;

    if rate_num != 0 && rate_denom != 0 {
        let sample_rate = rate_denom as f32 / rate_num as f32;

        if sample_rate.is_finite()
            && (8000.0..=384000.0).contains(&sample_rate)
            && sample_rate != data.processor_rate
        {
            #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
            if data.processor_rate == 48_000.0
                || sample_rate == 48_000.0
            {
                if let Some(stream) =
                    data.neural_stream.as_mut()
                {
                    stream.reset_for_rate_change();
                }
            }

            data.processor = AudioProcessor::new(sample_rate);
            data.processor_rate = sample_rate;
            data.input_observer = crate::backend::loudness_meter::InputObserver::new(sample_rate);
        }
    }

    data.input_observer.observe(left, right);

    let enabled = data.enabled.load(Ordering::Relaxed);

    #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
    if let Some(stream) = data.neural_stream.as_mut() {
        if data.processor_rate == 48_000.0 {
            if enabled {
                stream.resume();
            } else {
                stream.disable();
            }

            // Preserve the same delay during ordinary
            // enable/disable toggles at 48 kHz.
            stream.process_stereo(left, right);
        } else {
            stream.disable();
        }
    }

    if enabled {
        if data.resume_trial && matches!(data.processor_rate as u32, 44100 | 48000) {
            let falling = data.input_observer.falling();
            let cut = data.processor.process_trial(left, right, falling);
            data.input_observer.record_cut(cut);
        } else {
            data.processor.process_stereo(left, right);
        }
    } else if data.resume_trial {
        data.processor.reset_trial_timing();
    }

    #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
    if let Some(stream) = data.neural_stream.as_ref() {
        for (counter, value) in data.neural_telemetry.iter()
            .zip(stream.live_statistics())
        {
            counter.store(value, Ordering::Relaxed);
        }
    }

    // HARD OUTPUT TEST: force actual playback buffer -20 dB.
    for sample in left.iter_mut() {
        *sample *= 1.0;
    }
    for sample in right.iter_mut() {
        *sample *= 1.0;
    }

    data.gain_telemetry.store(
        data.processor.current_gain_db().to_bits(),
        Ordering::Relaxed,
    );
    data.limiter_telemetry.store(
        data.processor.limiter_gain_db().to_bits(),
        Ordering::Relaxed,
    );

    // Publish the final, post-DSP RMS every buffer for periodic
    // non-RT diagnostics. Reused below for the existing gated log
    // instead of recomputing it.
    let post_gain_db = rms_db(left).max(rms_db(right));
    data.output_telemetry
        .store(post_gain_db.to_bits(), Ordering::Relaxed);

    if should_log {
        eprintln!(
            "🔬 playback RMS: pre={pre_gain_db:.2} dB  post={post_gain_db:.2} dB  Δ={:.2} dB  applied_gain={:.2} dB",
            post_gain_db - pre_gain_db,
            data.processor.current_gain_db()
        );
        let _ = std::io::stderr().flush();
    }
}

unsafe extern "C" fn capture_state_changed(
    _data: *mut c_void,
    _old: i32,
    state: i32,
    error: *const c_char,
) {
    let error_text = if error.is_null() {
        ""
    } else {
        unsafe { std::ffi::CStr::from_ptr(error) }
            .to_str()
            .unwrap_or("<invalid>")
    };

    eprintln!("🔎 OneVolume input state_changed: state={state}, error={error_text}");
    let _ = std::io::stderr().flush();
}

unsafe extern "C" fn playback_state_changed(
    _data: *mut c_void,
    _old: i32,
    state: i32,
    error: *const c_char,
) {
    let error_text = if error.is_null() {
        ""
    } else {
        unsafe { std::ffi::CStr::from_ptr(error) }
            .to_str()
            .unwrap_or("<invalid>")
    };

    eprintln!("🔎 OneVolume output state_changed: state={state}, error={error_text}");
    let _ = std::io::stderr().flush();
}

static CAPTURE_EVENTS: PwFilterEvents = PwFilterEvents {
    version: 1,
    destroy: None,
    state_changed: Some(capture_state_changed),
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(capture_process),
    drained: None,
    command: None,
};

static PLAYBACK_EVENTS: PwFilterEvents = PwFilterEvents {
    version: 1,
    destroy: None,
    state_changed: Some(playback_state_changed),
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(playback_process),
    drained: None,
    command: None,
};

fn set_property(props: *mut c_void, key: &str, value: &str) -> anyhow::Result<()> {
    let key = CString::new(key)?;
    let value = CString::new(value)?;

    let result = unsafe { pw_properties_set(props, key.as_ptr(), value.as_ptr()) };

    if result < 0 {
        anyhow::bail!("failed to set PipeWire property {key:?}");
    }

    Ok(())
}

pub struct PrototypeFilter {
    capture: *mut PwFilter,
    playback: *mut PwFilter,
    #[allow(dead_code)]
    capture_data: Box<CaptureData>,
    #[allow(dead_code)]
    playback_data: Box<PlaybackData>,
    _capture_name: CString,
    _playback_name: CString,
}

unsafe impl Send for PrototypeFilter {}

impl PrototypeFilter {
    pub fn new(
        mainloop: &MainLoopRc,
        loudness_telemetry: Arc<AtomicU32>,
        gain_telemetry: Arc<AtomicU32>,
        limiter_telemetry: Arc<AtomicU32>,
        output_telemetry: Arc<AtomicU32>,
        enabled: Arc<AtomicBool>,
        #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
        neural_telemetry: Arc<[std::sync::atomic::AtomicU64; 12]>,
    ) -> anyhow::Result<Self> {
        let capture_name = CString::new(CAPTURE_NAME)?;
        let playback_name = CString::new(PLAYBACK_NAME)?;

        let ring = Arc::new(AudioRing::new());

        let mut capture_data = Box::new(CaptureData {
            input_fl: std::ptr::null_mut(),
            input_fr: std::ptr::null_mut(),
            ring: Arc::clone(&ring),
        });

        let mut playback_data = Box::new(PlaybackData {
            output_fl: std::ptr::null_mut(),
            output_fr: std::ptr::null_mut(),
            ring,
            input_observer: crate::backend::loudness_meter::InputObserver::new(48_000.0),
            resume_trial: {
                let on = std::env::var("ONEVOLUME_RESUME_TRIAL").as_deref() == Ok("1");
                if on { eprintln!("OV trial: fade + resume cap enabled"); }
                on
            },
            processor: AudioProcessor::new(48_000.0),
            processor_rate: 48_000.0,
            #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
            neural_stream: match crate::backend::neural_stream::NeuralStream::new_with_telemetry(
                Some(Arc::clone(&neural_telemetry))
            ) {
                Ok(stream) => {
                    eprintln!("OneVolume: neural engine initialized");
                    Some(stream)
                }
                Err(error) => {
                    eprintln!("OneVolume: neural unavailable: {error}");
                    None
                }
            },
            #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
            neural_telemetry,
            loudness_telemetry,
            gain_telemetry,
            limiter_telemetry,
            output_telemetry,
            enabled,
        });

        let capture_callback_data = (&mut *capture_data) as *mut CaptureData as *mut c_void;

        let playback_callback_data = (&mut *playback_data) as *mut PlaybackData as *mut c_void;

        let capture_props =
            unsafe { pw_properties_new(std::ptr::null(), std::ptr::null::<*const c_char>()) };

        if capture_props.is_null() {
            anyhow::bail!("failed to create OneVolume input properties");
        }

        let instance = super::selective::instance();
        set_property(capture_props, "onevolume.instance", &instance)?;
        set_property(capture_props, "node.virtual", "true")?;
        set_property(capture_props, "priority.session", "1")?;
        if std::env::var("OV_VLC_PROBE").as_deref() == Ok("1") {
            eprintln!("OV-ROUTE VLC probe: standalone input sink");
        } else {
            set_property(capture_props, "node.link-group", "onevolume-dsp")?;
        }
        set_property(capture_props, "media.class", "Audio/Sink")?;
        set_property(capture_props, "node.name", "onevolume-input")?;
        set_property(capture_props, "node.description", "OneVolume Input")?;
        set_property(capture_props, "node.autoconnect", "false")?;
        set_property(capture_props, "node.want-driver", "false")?;
        set_property(capture_props, "node.always-process", "true")?;

        let playback_props =
            unsafe { pw_properties_new(std::ptr::null(), std::ptr::null::<*const c_char>()) };

        if playback_props.is_null() {
            unsafe {
                pw_properties_free(capture_props);
            }
            anyhow::bail!("failed to create OneVolume output properties");
        }

        set_property(playback_props, "media.class", "Stream/Output/Audio")?;
        set_property(playback_props, "node.name", "onevolume-output")?;
        set_property(playback_props, "node.description", "OneVolume Output")?;
        set_property(playback_props, "node.link-group", "onevolume-dsp")?;
        set_property(playback_props, "onevolume.instance", &instance)?;
        set_property(playback_props, "node.autoconnect", "false")?;
        set_property(playback_props, "node.passive", "false")?;
        set_property(playback_props, "node.want-driver", "false")?;
        set_property(playback_props, "node.always-process", "true")?;

        let capture = unsafe {
            pw_filter_new_simple(
                mainloop.loop_().as_raw_ptr().cast(),
                capture_name.as_ptr(),
                capture_props,
                &CAPTURE_EVENTS,
                capture_callback_data,
            )
        };

        if capture.is_null() {
            anyhow::bail!("failed to create OneVolume input filter");
        }

        let playback = unsafe {
            pw_filter_new_simple(
                mainloop.loop_().as_raw_ptr().cast(),
                playback_name.as_ptr(),
                playback_props,
                &PLAYBACK_EVENTS,
                playback_callback_data,
            )
        };

        if playback.is_null() {
            unsafe {
                pw_filter_destroy(capture);
            }
            anyhow::bail!("failed to create OneVolume output filter");
        }

        let make_port_props = |name: &str, channel: &str| -> *mut c_void {
            let props = unsafe { pw_properties_new(std::ptr::null(), std::ptr::null::<c_void>()) };
            let _ = set_property(props, "format.dsp", "32 bit float mono audio");
            let _ = set_property(props, "port.name", name);
            let _ = set_property(props, "audio.channel", channel);
            props
        };

        let input_fl_props = make_port_props("input_FL", "FL");
        let input_fr_props = make_port_props("input_FR", "FR");
        let output_fl_props = make_port_props("output_FL", "FL");
        let output_fr_props = make_port_props("output_FR", "FR");

        let input_fl = unsafe {
            pw_filter_add_port(
                capture,
                PW_DIRECTION_INPUT,
                PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                0,
                input_fl_props,
                std::ptr::null(),
                0,
            )
        };

        let input_fr = unsafe {
            pw_filter_add_port(
                capture,
                PW_DIRECTION_INPUT,
                PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                0,
                input_fr_props,
                std::ptr::null(),
                0,
            )
        };

        let output_fl = unsafe {
            pw_filter_add_port(
                playback,
                PW_DIRECTION_OUTPUT,
                PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                0,
                output_fl_props,
                std::ptr::null(),
                0,
            )
        };

        let output_fr = unsafe {
            pw_filter_add_port(
                playback,
                PW_DIRECTION_OUTPUT,
                PW_FILTER_PORT_FLAG_MAP_BUFFERS,
                0,
                output_fr_props,
                std::ptr::null(),
                0,
            )
        };

        capture_data.input_fl = input_fl;
        capture_data.input_fr = input_fr;

        playback_data.output_fl = output_fl;
        playback_data.output_fr = output_fr;

        if input_fl.is_null() || input_fr.is_null() || output_fl.is_null() || output_fr.is_null() {
            unsafe {
                pw_filter_destroy(playback);
                pw_filter_destroy(capture);
            }
            anyhow::bail!("failed to create OneVolume filter ports");
        }

        #[cfg(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb"))]
        let probe_enabled = playback_data.neural_stream.is_some()
            && std::env::var("ONEVOLUME_TEST_LATENCY")
                .as_deref() == Ok("1");

        #[cfg(not(all(feature = "deep-filter-rt", feature = "ndarray", feature = "rtrb")))]
        let probe_enabled = false;

        let result = unsafe {
            pw_filter_connect(
                capture,
                PW_FILTER_FLAG_RT_PROCESS,
                std::ptr::null(),
                0,
            )
        };

        if result < 0 {
            unsafe {
                pw_filter_destroy(playback);
                pw_filter_destroy(capture);
            }
            anyhow::bail!("failed to connect OneVolume input filter: {result}");
        }

        let result =
            unsafe { pw_filter_connect(playback, PW_FILTER_FLAG_RT_PROCESS, std::ptr::null(), 0) };

        if result < 0 {
            unsafe {
                pw_filter_destroy(playback);
                pw_filter_destroy(capture);
            }
            anyhow::bail!("failed to connect OneVolume output filter: {result}");
        }

        if probe_enabled {
            #[repr(C, align(8))]
            struct PortLatencyPod {
                header: [u32; 4],
                direction: [u32; 6],
                min_header: [u32; 4],
                min_ns: i64,
                max_header: [u32; 4],
                max_ns: i64,
            }

            let latency = PortLatencyPod {
                header: [
                    80,
                    libspa_sys::SPA_TYPE_Object,
                    libspa_sys::SPA_TYPE_OBJECT_ParamLatency,
                    libspa_sys::SPA_PARAM_Latency,
                ],
                direction: [
                    libspa_sys::SPA_PARAM_LATENCY_direction,
                    0,
                    4,
                    libspa_sys::SPA_TYPE_Id,
                    PW_DIRECTION_INPUT as u32,
                    0,
                ],
                min_header: [
                    libspa_sys::SPA_PARAM_LATENCY_minNs,
                    0,
                    8,
                    libspa_sys::SPA_TYPE_Long,
                ],
                min_ns: 90_000_000,
                max_header: [
                    libspa_sys::SPA_PARAM_LATENCY_maxNs,
                    0,
                    8,
                    libspa_sys::SPA_TYPE_Long,
                ],
                max_ns: 90_000_000,
            };

            let params = [
                (&latency as *const PortLatencyPod)
                    .cast::<c_void>()
            ];

            for port in [input_fl, input_fr] {
                let result = unsafe {
                    pw_filter_update_params(
                        capture,
                        port,
                        params.as_ptr(),
                        1,
                    )
                };

                eprintln!(
                    "OneVolume: port latency probe result={result}"
                );
            }
        }

        let result = unsafe { pw_filter_set_active(capture, true) };

        if result < 0 {
            unsafe {
                pw_filter_destroy(playback);
                pw_filter_destroy(capture);
            }
            anyhow::bail!("failed to activate OneVolume input filter: {result}");
        }

        let result = unsafe { pw_filter_set_active(playback, true) };

        if result < 0 {
            unsafe {
                pw_filter_destroy(playback);
                pw_filter_destroy(capture);
            }
            anyhow::bail!("failed to activate OneVolume output filter: {result}");
        }

        Ok(Self {
            capture,
            playback,
            capture_data,
            playback_data,
            _capture_name: capture_name,
            _playback_name: playback_name,
        })
    }
}

impl Drop for PrototypeFilter {
    fn drop(&mut self) {
        unsafe {
            if !self.capture.is_null() {
                pw_filter_destroy(self.capture);
                self.capture = std::ptr::null_mut();
            }

            if !self.playback.is_null() {
                pw_filter_destroy(self.playback);
                self.playback = std::ptr::null_mut();
            }
        }
    }
}
