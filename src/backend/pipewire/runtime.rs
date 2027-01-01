use std::{
    cell::RefCell,
    time::Instant,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::Receiver,
    },
};

use pipewire::link::Link;
use pipewire::node::Node;
use pipewire::stream::StreamRc;

use crate::backend::events::UiCommand;

pub type SharedRuntime = Rc<RefCell<Runtime>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkInfo {
    pub output_node_id: u32,
    pub output_port_id: u32,
    pub input_node_id: u32,
    pub input_port_id: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RoutingPorts {
    pub app_node: Option<u32>,
    pub app_fl: Option<u32>,
    pub app_fr: Option<u32>,
    pub input_node: Option<u32>,
    pub input_fl: Option<u32>,
    pub input_fr: Option<u32>,
    pub output_node: Option<u32>,
    pub output_fl: Option<u32>,
    pub output_fr: Option<u32>,
    pub alsa_node: Option<u32>,
    pub alsa_fl: Option<u32>,
    pub alsa_fr: Option<u32>,
}

/// A supported app's audio stream, tracked purely as data — no
/// PipeWire types in here at all. This is what the UI (or diagnostics,
/// for now) should read from, instead of re-querying PipeWire or
/// parsing println! output.
#[derive(Debug, Clone)]
pub struct ActiveStream {
    /// Not read directly yet — callers already have the id from the
    /// HashMap key when iterating internally. Kept for the planned
    /// "list all active streams" UI view (via `active_streams()`),
    /// where a caller holding an owned `ActiveStream` outside the map
    /// would need it.
    #[allow(dead_code)]
    pub id: u32,
    pub application: String,
    pub state: String,
}

pub struct Runtime {
    /// Nodes we're actively leveling, keyed by node id, so the shared
    /// capture callback can reach every one of them to write volume
    /// back on. Multiple supported apps/streams all end up in here —
    /// they all share the ONE capture stream below, since it measures
    /// the whole speaker output anyway, not any single app's audio.
    leveled_nodes: HashMap<u32, Rc<Node>>,

    /// The one global capture stream, once it's been created. A real,
    /// cloneable `StreamRc` (not leaked) — stopping/resuming it means
    /// calling `.disconnect()`/`.connect()` on this, not tearing down
    /// and rebuilding.
    capture_stream: Option<StreamRc>,
    capture_stop_deadline: Option<Instant>,

    /// Set when capture stops (0 nodes actually running) — checked and
    /// cleared by the capture process() callback on its next buffer,
    /// which calls `Leveler::reset()` so gain snaps back to neutral
    /// instead of drifting on quiet background noise with nothing to
    /// apply it to.
    leveler_reset_requested: bool,

    /// Supported apps currently playing audio, keyed by node id.
    /// Inserted when a supported app's stream is first seen, updated
    /// on every state change, removed when the stream/app closes.
    active_streams: HashMap<u32, ActiveStream>,

    /// Held until `start_global_capture` claims it (via
    /// `take_command_receiver`) the first time capture actually
    /// starts. `Option` because `Receiver` isn't `Clone` and this can
    /// only be taken once — matches the "capture starts exactly once"
    /// dedup already in place for the stream itself.
    command_receiver: Option<Receiver<UiCommand>>,

    /// PipeWire links created by OneVolume. Keeping the proxies alive keeps
    /// the client-created links alive for the lifetime of the runtime.
    routing_links: Vec<Link>,
    routing_ports: RoutingPorts,
    observed_links: HashMap<u32, LinkInfo>,
    pending_routing_links: HashSet<LinkInfo>,
    pending_destroy_links: HashSet<u32>,
    reconciling: HashSet<u32>,
    audio_processor_loudness_telemetry: Option<Arc<AtomicU32>>,
    audio_processor_gain_telemetry: Option<Arc<AtomicU32>>,
    audio_processor_limiter_telemetry: Option<Arc<AtomicU32>>,
    audio_processor_output_telemetry: Option<Arc<AtomicU32>>,
}

impl Runtime {
    pub fn new(command_receiver: Receiver<UiCommand>) -> SharedRuntime {
        Rc::new(RefCell::new(Self {
            leveled_nodes: HashMap::new(),
            capture_stream: None,
            capture_stop_deadline: None,
            leveler_reset_requested: false,
            active_streams: HashMap::new(),
            command_receiver: Some(command_receiver),
            routing_links: Vec::new(),
            routing_ports: RoutingPorts::default(),
            observed_links: HashMap::new(),
            pending_routing_links: HashSet::new(),
            pending_destroy_links: HashSet::new(),
            reconciling: HashSet::new(),
            audio_processor_loudness_telemetry: None,
            audio_processor_gain_telemetry: None,
            audio_processor_limiter_telemetry: None,
            audio_processor_output_telemetry: None,
        }))
    }

    pub fn take_command_receiver(&mut self) -> Option<Receiver<UiCommand>> {
        self.command_receiver.take()
    }

    pub fn request_leveler_reset(&mut self) {
        self.leveler_reset_requested = true;
    }

    pub fn take_leveler_reset_request(&mut self) -> bool {
        std::mem::replace(&mut self.leveler_reset_requested, false)
    }

    pub fn add_leveled_node(&mut self, id: u32, node: Rc<Node>) {
        self.leveled_nodes.insert(id, node);
    }

    pub fn stop_leveling(&mut self, id: u32) {
        self.leveled_nodes.remove(&id);
    }

    pub fn leveled_node_count(&self) -> usize {
        self.leveled_nodes.len()
    }

    pub fn defer_capture_stop(&mut self) {
        self.capture_stop_deadline =
            Some(Instant::now() + std::time::Duration::from_secs(3));
    }

    pub fn cancel_deferred_capture_stop(&mut self) {
        self.capture_stop_deadline = None;
    }

    pub fn take_expired_capture_stop(&mut self) -> bool {
        if self.leveled_nodes.is_empty()
            && self.capture_stop_deadline.is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.capture_stop_deadline = None;
            true
        } else {
            false
        }
    }

    /// Every node id currently registered for leveling, regardless of
    /// running state -- used to retry target.object redirection for
    /// apps detected before onevolume-input's own node was discovered.
    pub fn leveled_node_ids(&self) -> Vec<u32> {
        self.leveled_nodes.keys().copied().collect()
    }

    /// Every node id currently registered for leveling, regardless of
    /// running/state -- used to retry target.object redirection for
    /// apps that were detected before onevolume-input's own node was

    /// Every node that's both registered for leveling AND currently
    /// in the "Running" state — i.e. the set of nodes that should
    /// actually receive the computed gain right now. A node that's
    /// registered but Suspended/Idle (paused) is skipped, without
    /// needing a separate per-node pause flag: its own ActiveStream
    /// state already tells us that.
    pub fn running_leveled_nodes(&self) -> Vec<(u32, Rc<Node>)> {
        self.leveled_nodes
            .iter()
            .filter(|(id, _)| {
                self.active_streams
                    .get(id)
                    .map(|s| s.state == "Running")
                    .unwrap_or(false)
            })
            .map(|(id, node)| (*id, node.clone()))
            .collect()
    }

    /// Name of a currently-"Running" supported app, if any — for the
    /// UI's "Watching: ___" display. Picks the first match if more
    /// than one app happens to be playing at once; good enough for a
    /// single-line "what's playing" summary.
    pub fn current_running_app_name(&self) -> Option<String> {
        self.active_streams
            .values()
            .find(|s| s.state == "Running")
            .map(|s| s.application.clone())
    }

    pub fn set_capture_stream(&mut self, stream: StreamRc) {
        self.capture_stream = Some(stream);
    }

    pub fn capture_stream(&self) -> Option<StreamRc> {
        self.capture_stream.clone()
    }

    /// Insert (first time seen) or update (state change) a stream entry.
    pub fn upsert_active_stream(&mut self, id: u32, application: String, state: String) {
        self.active_streams
            .entry(id)
            .and_modify(|s| s.state = state.clone())
            .or_insert(ActiveStream {
                id,
                application,
                state,
            });
    }

    pub fn remove_active_stream(&mut self, id: u32) {
        self.active_streams.remove(&id);
    }

    /// Everything the UI needs to show "what's playing right now" — no
    /// PipeWire query required. Not called yet (the single-app
    /// `current_running_app_name` covers today's UI mockup), but kept
    /// for the planned "list all active streams" view rather than
    /// deleted — see roadmap item for multi-app display.
    #[allow(dead_code)]
    pub fn active_streams(&self) -> Vec<ActiveStream> {
        self.active_streams.values().cloned().collect()
    }

    pub fn has_stream(&self, id: u32) -> bool {
        self.active_streams.contains_key(&id)
    }

    /// Just the state string for one stream, if we're tracking it — used
    /// to detect a real change vs. PipeWire re-notifying the same state.
    pub fn active_stream_state(&self, id: u32) -> Option<String> {
        self.active_streams.get(&id).map(|s| s.state.clone())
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

    pub fn add_routing_link(&mut self, link: Link) {
        self.routing_links.push(link);
    }

    pub fn set_routing_node(&mut self, kind: &str, node_id: u32) {
        match kind {
            "app" => self.routing_ports.app_node = Some(node_id),
            "input" => self.routing_ports.input_node = Some(node_id),
            "output" => self.routing_ports.output_node = Some(node_id),
            "alsa" => self.routing_ports.alsa_node = Some(node_id),
            _ => {}
        }
    }

    pub fn set_routing_port(&mut self, kind: &str, node_id: u32, port_id: u32) {
        match kind {
            "app_fl" => {
                self.routing_ports.app_node = Some(node_id);
                self.routing_ports.app_fl = Some(port_id);
            }
            "app_fr" => {
                self.routing_ports.app_node = Some(node_id);
                self.routing_ports.app_fr = Some(port_id);
            }
            "input_fl" => {
                self.routing_ports.input_node = Some(node_id);
                self.routing_ports.input_fl = Some(port_id);
            }
            "input_fr" => {
                self.routing_ports.input_node = Some(node_id);
                self.routing_ports.input_fr = Some(port_id);
            }
            "output_fl" => {
                self.routing_ports.output_node = Some(node_id);
                self.routing_ports.output_fl = Some(port_id);
            }
            "output_fr" => {
                self.routing_ports.output_node = Some(node_id);
                self.routing_ports.output_fr = Some(port_id);
            }
            "alsa_fl" => {
                self.routing_ports.alsa_node = Some(node_id);
                self.routing_ports.alsa_fl = Some(port_id);
            }
            "alsa_fr" => {
                self.routing_ports.alsa_node = Some(node_id);
                self.routing_ports.alsa_fr = Some(port_id);
            }
            _ => {}
        }
    }

    pub fn clear_routing_ports(&mut self) {
        self.routing_ports = RoutingPorts::default();
    }

    pub fn routing_ports(&self) -> RoutingPorts {
        self.routing_ports
    }

    pub fn onevolume_input_node_id(&self) -> Option<u32> {
        self.routing_ports.input_node
    }

    pub fn clear_onevolume_input(&mut self) {
        self.routing_ports.input_node = None;
        self.routing_ports.input_fl = None;
        self.routing_ports.input_fr = None;
    }

    pub fn observe_link(&mut self, id: u32, info: LinkInfo) {
        self.pending_routing_links.remove(&info);
        self.observed_links.insert(id, info);
    }

    pub fn routing_link_exists_or_pending(&self, info: LinkInfo) -> bool {
        self.observed_links
            .values()
            .any(|existing| *existing == info)
            || self.pending_routing_links.contains(&info)
    }

    pub fn mark_routing_link_pending(&mut self, info: LinkInfo) {
        self.pending_routing_links.insert(info);
    }

    pub fn destroy_link_pending(&self, id: u32) -> bool {
        self.pending_destroy_links.contains(&id)
    }

    pub fn mark_destroy_link_pending(&mut self, id: u32) {
        self.pending_destroy_links.insert(id);
    }

    pub fn clear_destroy_link_pending(&mut self, id: u32) {
        self.pending_destroy_links.remove(&id);
    }

    pub fn remove_observed_link(&mut self, id: u32) -> Option<LinkInfo> {
        self.observed_links.remove(&id)
    }

    pub fn links_for_output_node(&self, node_id: u32) -> Vec<(u32, LinkInfo)> {
        self.observed_links
            .iter()
            .filter(|(_, info)| info.output_node_id == node_id)
            .map(|(id, info)| (*id, *info))
            .collect()
    }

    pub fn begin_reconcile(&mut self, node_id: u32) -> bool {
        self.reconciling.insert(node_id)
    }

    pub fn end_reconcile(&mut self, node_id: u32) {
        self.reconciling.remove(&node_id);
    }
}
