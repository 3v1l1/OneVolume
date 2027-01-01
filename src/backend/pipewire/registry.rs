use crate::backend::pipewire::runtime::LinkInfo;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use pipewire::link::Link;

use pipewire::{core::CoreRc, registry::RegistryRc, types::ObjectType};

use libspa::param::ParamType;

use super::capture;
use super::runtime::SharedRuntime;
use crate::backend::detector::Detector;
use crate::backend::events::PipeWireEvent;

pub fn attach(
    runtime: SharedRuntime,
    registry: &RegistryRc,
    core: &CoreRc,
    sender: Sender<PipeWireEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    let registry_clone = registry.clone();
    let runtime_clone = runtime.clone();
    let runtime_clone_for_remove = runtime.clone();
    let core_clone = core.clone();

    let listener = registry
        .add_listener_local()
        .global(move |global| {
            let runtime = runtime_clone.clone();

            if global.type_ == ObjectType::Link {
                if let Some(props) = global.props.as_ref() {
                    let output_node = props
                        .get("link.output.node")
                        .and_then(|v| v.parse::<u32>().ok());

                    let output_port = props
                        .get("link.output.port")
                        .and_then(|v| v.parse::<u32>().ok());

                    let input_node = props
                        .get("link.input.node")
                        .and_then(|v| v.parse::<u32>().ok());

                    let input_port = props
                        .get("link.input.port")
                        .and_then(|v| v.parse::<u32>().ok());

                    if let (
                        Some(output_node),
                        Some(output_port),
                        Some(input_node),
                        Some(input_port),
                    ) = (output_node, output_port, input_node, input_port)
                    {
                        runtime.borrow_mut().observe_link(
                            global.id,
                            super::runtime::LinkInfo {
                                output_node_id: output_node,
                                output_port_id: output_port,
                                input_node_id: input_node,
                                input_port_id: input_port,
                            },
                        );

                        println!(
                            "🔗 Link discovered: id={} {} -> {}",
                            global.id, output_node, input_node
                        );

                        reconcile_node_links(&runtime, &core_clone, &registry_clone, output_node);
                    }
                }

                return;
            }

            if global.type_ == ObjectType::Port {
                if let Some(props) = global.props.as_ref() {
                    let port_name = props.get("port.name").unwrap_or("");
                    let node_id = props
                        .get("node.id")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(0);

                    println!(
                        "🔌 Port discovered: id={} node={} name={} direction={:?}",
                        global.id,
                        node_id,
                        port_name,
                        props.get("port.direction").unwrap_or("unknown"),
                    );

                    // Supported application streams expose output_FL/FR.
                    // Port events can arrive after the Node event, so use the
                    // Runtime stream table to identify the owning app node.
                    if (port_name == "output_FL" || port_name == "output_FR")
                        && runtime.borrow().has_stream(node_id)
                    {
                        let kind = if port_name == "output_FL" {
                            "app_fl"
                        } else {
                            "app_fr"
                        };

                        runtime
                            .borrow_mut()
                            .set_routing_port(kind, node_id, global.id);
                    }

                    let routing_ports = runtime.borrow().routing_ports();

                    let kind = if routing_ports.input_node == Some(node_id) {
                        "input"
                    } else if routing_ports.output_node == Some(node_id) {
                        "output"
                    } else if routing_ports.alsa_node == Some(node_id) {
                        "alsa"
                    } else {
                        ""
                    };

                    if !kind.is_empty() {
                        let port_kind = match port_name {
                            "input_FL" | "output_FL" | "playback_FL" => "fl",
                            "input_FR" | "output_FR" | "playback_FR" => "fr",
                            _ => "",
                        };

                        if !port_kind.is_empty() {
                            runtime.borrow_mut().set_routing_port(
                                &format!("{kind}_{port_kind}"),
                                node_id,
                                global.id,
                            );
                        }

                        // Reconcile tracked apps when a recreated
                        // OneVolume input port appears.
                        if node_id
                            == runtime
                                .borrow()
                                .onevolume_input_node_id()
                                .unwrap_or(u32::MAX)
                        {
                            let app_ids = runtime.borrow().leveled_node_ids();

                            for app_id in app_ids {
                                reconcile_node_links(
                                    &runtime,
                                    &core_clone,
                                    &registry_clone,
                                    app_id,
                                );
                            }
                        }

                        // Reconcile the OneVolume output -> physical ALSA
                        // path when the output ports become available.
                        // The output reconciliation uses node_id to identify
                        // the routing endpoint, so pass the output node itself.
                        if node_id
                            == runtime
                                .borrow()
                                .routing_ports()
                                .output_node
                                .unwrap_or(u32::MAX)
                        {
                            reconcile_node_links(&runtime, &core_clone, &registry_clone, node_id);
                        }
                    }
                }

                return;
            }

            if global.type_ != ObjectType::Node {
                return;
            }

            let props = match global.props.as_ref() {
                Some(props) => props,
                // A node with no properties at all can't be an audio
                // stream we care about (no media.class to check).
                None => return,
            };

            let node_id = global.id;
            let node_name = props.get("node.name").unwrap_or("");

            let media_class = props.get("media.class").unwrap_or("");

            // Record the PipeWire nodes that form OneVolume's routing path.
            if node_name == "onevolume-input" {
                runtime.borrow_mut().set_routing_node("input", node_id);
            } else if node_name == "onevolume-output" {
                runtime.borrow_mut().set_routing_node("output", node_id);
            } else if media_class == "Audio/Sink" && node_name.starts_with("alsa_output.") {
                runtime.borrow_mut().set_routing_node("alsa", node_id);
            }

            let media_class = props.get("media.class").unwrap_or("");

            // Step 2: ignore everything that isn't an app's audio
            // playback stream — this filters out the dummy/freewheel
            // drivers, the webcam, mic/speaker sinks, MIDI bridges,
            // etc. before we ever bind or print anything about them.
            if !Detector::is_audio_playback_stream(media_class) {
                return;
            }

            // Prefer application.name (what browsers/media players set
            // for their playback stream); fall back to node.name for
            // apps that don't set it.
            let app_name = props
                .get("application.name")
                .or_else(|| props.get("node.name"))
                .unwrap_or("");

            let is_supported = Detector::is_supported(app_name);

            // Safety dedup: if this exact node id is already tracked
            // (its `global` callback shouldn't normally fire twice,
            // but this makes it impossible to accidentally double-bind
            // regardless), skip it.
            if runtime.borrow().has_stream(node_id) {
                return;
            }

            if is_supported {
                println!();
                println!("🎬 Supported application detected!");
                println!();
                println!("  {app_name}");
                println!();
            } else {
                // Some other app's audio stream — not one we're set up
                // to level yet. Log it quietly so it's easy to spot
                // which apps to add to config::SUPPORTED_APPS.
                println!("Audio stream from \"{app_name}\" (not on the supported list yet)");
                return;
            }

            use pipewire::node::Node;

            let node: Node = match registry_clone.bind(global) {
                Ok(node) => node,
                Err(err) => {
                    eprintln!("Bind failed: {err}");
                    return;
                }
            };

            // Seed the ActiveStream entry right away so the UI has
            // something to show even before the first info callback
            // arrives.
            runtime.borrow_mut().upsert_active_stream(
                node_id,
                app_name.to_string(),
                "Unknown".to_string(),
            );

            let runtime_for_info = runtime.clone();
            let core_for_info = core_clone.clone();
            let sender_for_info = sender.clone();
            let app_name_for_info = app_name.to_string();

            let listener = node
                .add_listener_local()
                .info(move |info| {
                    let new_state = format!("{:?}", info.state());

                    // PipeWire re-fires info() every time the node's
                    // volume changes — which, once the leveler is
                    // running, can be ~20x/sec. Only print when the
                    // *state* (Suspended/Running/Idle) actually
                    // changes, so real transitions are visible instead
                    // of drowned in noise. ActiveStream is still kept
                    // fully up to date either way.
                    let previous_state = runtime_for_info.borrow().active_stream_state(node_id);
                    if previous_state.as_deref() != Some(new_state.as_str()) {
                        super::node::print_info(info);
                    }

                    runtime_for_info.borrow_mut().upsert_active_stream(
                        node_id,
                        app_name_for_info.clone(),
                        new_state,
                    );

                    // THE ACTUAL FIX: base the stop/resume decision on
                    // whether anything is really "Running" right now
                    // (same thing the "N node(s) receiving it" counter
                    // already reads), not on whether the node still
                    // exists at all. A paused/idle app stays registered
                    // — this is what catches that case, instead of
                    // only global_remove (which only fires when the
                    // node is fully destroyed).
                    let anything_running =
                        !runtime_for_info.borrow().running_leveled_nodes().is_empty();

                    // Keep capture connected across temporary Suspended/Running
                    // transitions; stop_capture runs when the last node is removed.
                    let _ = anything_running;
                })
                .param(|_seq, _id, _index, _next, _| {})
                .register();

            node.subscribe_params(&[ParamType::Props]);
            node.enum_params(1, Some(ParamType::Props), 0, u32::MAX);

            // The info/param listener stays alive for the life of the
            // program (leaked, same as the stream in capture.rs).
            std::mem::forget(listener);

            let node_rc = Rc::new(node);

            // Register this node so the (single, global) capture
            // stream's process() callback starts writing computed
            // gain to it whenever it's "Running".
            {
                let mut rt = runtime.borrow_mut();
                rt.add_leveled_node(node_id, node_rc);
                rt.cancel_deferred_capture_stop();
            }

            // Routing is handled by endpoint-aware reconciliation.
            // This allows recreated application nodes to be routed again
            // without relying on a global "links active" flag.
            reconcile_node_links(&runtime, &core_clone, &registry_clone, node_id);

            // Create the capture stream on first use, or reconnect it
            // if it had been stopped (last node previously removed).
            // No-ops if it's already running.
            if let Err(err) =
                capture::ensure_capture_running(&core_clone, runtime.clone(), sender.clone())
            {
                eprintln!("Failed to start/resume capture: {err}");
            }
        })
        .global_remove(move |id| {
            let mut rt = runtime_clone_for_remove.borrow_mut();

            let was_onevolume_input = rt.onevolume_input_node_id() == Some(id);

            rt.clear_destroy_link_pending(id);

            if let Some(link_info) = rt.remove_observed_link(id) {
                println!(
                    "🧹 Link removed: id={} output_node={} input_node={}",
                    id, link_info.output_node_id, link_info.input_node_id
                );
                rt.end_reconcile(link_info.output_node_id);
            }

            let was_leveled_node = rt.leveled_node_ids().contains(&id);
            let removed_app = rt
                .active_streams()
                .into_iter()
                .find(|stream| stream.id == id)
                .map(|stream| stream.application)
                .unwrap_or_else(|| "unknown".to_string());
            rt.stop_leveling(id);
            rt.remove_active_stream(id);
            println!(
                "🔎 Node removed: id={id}, app={removed_app}, was_leveled_node={was_leveled_node}, remaining_leveled_nodes={}",
                rt.leveled_node_count()
            );

            if was_onevolume_input {
                println!(
                    "🧹 OneVolume input node removed: id={id}; clearing stale routing identity"
                );
                rt.clear_onevolume_input();
            }

            if was_leveled_node && rt.leveled_node_count() == 0 {
                rt.defer_capture_stop();
            }

            // Real lifecycle fix: when the last supported node
            // disappears, actually stop the capture stream
            // (Stream::disconnect()) instead of leaving it running
            // against nothing. It stays creatable-again via
            // ensure_capture_running the next time a supported app
            // starts playing.
        })
        .register();

    std::mem::forget(listener);

    Ok(())
}

fn reconcile_node_links(
    runtime: &SharedRuntime,
    core: &CoreRc,
    registry: &RegistryRc,
    node_id: u32,
) {
    let ports = runtime.borrow().routing_ports();

    // Reconcile the supported application's output -> OneVolume input.
    if runtime.borrow().leveled_node_ids().contains(&node_id) {
        if let (
            Some(app_node),
            Some(app_fl),
            Some(app_fr),
            Some(input_node),
            Some(input_fl),
            Some(input_fr),
        ) = (
            ports.app_node,
            ports.app_fl,
            ports.app_fr,
            ports.input_node,
            ports.input_fl,
            ports.input_fr,
        ) {
            if app_node == node_id {
                let should_reconcile = runtime.borrow_mut().begin_reconcile(node_id);

                if should_reconcile {
                    let links = runtime.borrow().links_for_output_node(app_node);

                    let has_fl = links.iter().any(|(_, info)| {
                        info.output_node_id == app_node
                            && info.output_port_id == app_fl
                            && info.input_node_id == input_node
                            && info.input_port_id == input_fl
                    });

                    let has_fr = links.iter().any(|(_, info)| {
                        info.output_node_id == app_node
                            && info.output_port_id == app_fr
                            && info.input_node_id == input_node
                            && info.input_port_id == input_fr
                    });

                    let fl_info = LinkInfo {
                        output_node_id: app_node,
                        output_port_id: app_fl,
                        input_node_id: input_node,
                        input_port_id: input_fl,
                    };

                    let fr_info = LinkInfo {
                        output_node_id: app_node,
                        output_port_id: app_fr,
                        input_node_id: input_node,
                        input_port_id: input_fr,
                    };

                    if !has_fl && !runtime.borrow().routing_link_exists_or_pending(fl_info) {
                        runtime.borrow_mut().mark_routing_link_pending(fl_info);
                        create_routing_link(core, runtime, app_node, app_fl, input_node, input_fl);
                    }

                    if !has_fr && !runtime.borrow().routing_link_exists_or_pending(fr_info) {
                        runtime.borrow_mut().mark_routing_link_pending(fr_info);
                        create_routing_link(core, runtime, app_node, app_fr, input_node, input_fr);
                    }

                    // Remove direct application -> physical sink bypasses.
                    let bypass_link_ids: Vec<u32> = links
                        .into_iter()
                        .filter(|(_, info)| {
                            info.input_node_id != input_node && info.output_node_id == app_node
                        })
                        .map(|(link_id, _)| link_id)
                        .collect();

                    for link_id in bypass_link_ids {
                        if runtime.borrow().destroy_link_pending(link_id) {
                            continue;
                        }

                        runtime.borrow_mut().mark_destroy_link_pending(link_id);

                        println!(
                            "🚫 Destroying bypass link: id={} output_node={}",
                            link_id, app_node
                        );

                        match registry.destroy_global(link_id).into_result() {
                            Ok(_) => {
                                println!("🗑️ Bypass link {} destruction requested", link_id);
                            }
                            Err(err) => {
                                runtime.borrow_mut().clear_destroy_link_pending(link_id);
                                eprintln!(
                                    "❌ Failed to destroy bypass link {}: {:?}",
                                    link_id, err
                                );
                            }
                        }
                    }

                    runtime.borrow_mut().end_reconcile(node_id);
                }
            }
        }
    }

    // Reconcile OneVolume output -> physical ALSA playback.
    let Some(output_node) = ports.output_node else {
        return;
    };

    let Some(output_fl) = ports.output_fl else {
        return;
    };

    let Some(output_fr) = ports.output_fr else {
        return;
    };

    let Some(alsa_node) = ports.alsa_node else {
        return;
    };

    let Some(alsa_fl) = ports.alsa_fl else {
        return;
    };

    let Some(alsa_fr) = ports.alsa_fr else {
        return;
    };

    // Only run this part when the event concerns one of the routing
    // endpoints. This avoids unrelated app events doing unnecessary work.
    if node_id != output_node && node_id != alsa_node {
        return;
    }

    let links = runtime.borrow().links_for_output_node(output_node);

    let has_fl = links.iter().any(|(_, info)| {
        info.output_node_id == output_node
            && info.output_port_id == output_fl
            && info.input_node_id == alsa_node
            && info.input_port_id == alsa_fl
    });

    let has_fr = links.iter().any(|(_, info)| {
        info.output_node_id == output_node
            && info.output_port_id == output_fr
            && info.input_node_id == alsa_node
            && info.input_port_id == alsa_fr
    });

    let fl_info = LinkInfo {
        output_node_id: output_node,
        output_port_id: output_fl,
        input_node_id: alsa_node,
        input_port_id: alsa_fl,
    };

    let fr_info = LinkInfo {
        output_node_id: output_node,
        output_port_id: output_fr,
        input_node_id: alsa_node,
        input_port_id: alsa_fr,
    };

    if !has_fl && !runtime.borrow().routing_link_exists_or_pending(fl_info) {
        runtime.borrow_mut().mark_routing_link_pending(fl_info);
        create_routing_link(core, runtime, output_node, output_fl, alsa_node, alsa_fl);
    }

    if !has_fr && !runtime.borrow().routing_link_exists_or_pending(fr_info) {
        runtime.borrow_mut().mark_routing_link_pending(fr_info);
        create_routing_link(core, runtime, output_node, output_fr, alsa_node, alsa_fr);
    }
}

fn create_routing_link(
    core: &CoreRc,
    runtime: &SharedRuntime,
    output_node: u32,
    output_port: u32,
    input_node: u32,
    input_port: u32,
) {
    let props = pipewire::properties::properties! {
        "link.output.node" => output_node.to_string(),
        "link.output.port" => output_port.to_string(),
        "link.input.node" => input_node.to_string(),
        "link.input.port" => input_port.to_string(),
    };

    match core.create_object::<Link>("link-factory", &props) {
        Ok(link) => {
            println!(
                "🔗 Rust link created: {}:{} -> {}:{}",
                output_node, output_port, input_node, input_port
            );
            runtime.borrow_mut().add_routing_link(link);
        }
        Err(err) => {
            eprintln!(
                "❌ Failed to create Rust link {}:{} -> {}:{}: {err}",
                output_node, output_port, input_node, input_port
            );
        }
    }
}
