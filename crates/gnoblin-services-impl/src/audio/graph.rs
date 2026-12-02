//! The fold of PipeWire's registry into what the `audio` service reads.
//!
//! Nothing here touches PipeWire: the client (`pipewire.rs`) turns each registry, node, metadata and core event into a call on
//! [`AudioGraph`], and publishes [`AudioGraph::reading`] after it. Keeping the fold apart is what lets each rule below be a unit test rather than a live graph:
//!
//! 1. **Which nodes count.** A node is a device when its `media.class` is `Audio/Sink` (an output) or `Audio/Source` or
//!    `Audio/Source/Virtual` (an input), and a stream when it is `Stream/Output/Audio` or `Stream/Input/Audio`. A node that is a monitor
//!    (`stream.monitor`, a peak meter's capture of a sink) counts as neither: [`tests::monitors_and_other_nodes_are_left_out`].
//! 2. **Volumes.** A node's volume comes from the `channelVolumes` and `mute` of its `Props`, linear; the reading shows them cubic, as
//!    `wpctl` does: [`tests::props_set_the_volume_cubic_and_a_partial_props_keeps_the_rest`].
//! 3. **Defaults.** The `default` metadata names the default devices by `node.name` (`default.audio.sink`, `default.audio.source`, as
//!    JSON `{"name": ...}`); a name no device has is no default: [`tests::the_default_metadata_names_the_defaults_by_node_name`].
//! 4. **Targets.** A stream's target is the device a link joins it to: [`tests::a_stream_targets_the_device_it_is_linked_to`].
//! 5. **Removal.** A removed global takes its node or link with it: [`tests::a_removed_node_goes_and_its_links_with_it`].
//! 6. **Nothing before the sync.** Until the core answered the first sync, the reading is `starting`: [`tests::nothing_reads_before_the_first_sync`].

use std::collections::BTreeMap;

use super::{DeviceReading, Flow, Reading, StreamReading, cubic};
use crate::backend::Reason;

/// The properties of a PipeWire object, by key.
pub(crate) type Props = BTreeMap<String, String>;

/// What a node of the graph is to the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeClass {
    Device(Flow),
    Stream(Flow),
}

impl NodeClass {
    /// The class of a node with `props`, or none for a node the service leaves out.
    pub(crate) fn of(props: &Props) -> Option<NodeClass> {
        let monitor = props.get("stream.monitor").is_some_and(|flag| flag == "true");
        if monitor {
            return None;
        }
        match props.get("media.class")?.as_str() {
            "Audio/Sink" => Some(NodeClass::Device(Flow::Output)),
            "Audio/Source" | "Audio/Source/Virtual" => Some(NodeClass::Device(Flow::Input)),
            "Stream/Output/Audio" => Some(NodeClass::Stream(Flow::Output)),
            "Stream/Input/Audio" => Some(NodeClass::Stream(Flow::Input)),
            _ => None,
        }
    }
}

/// One node the service follows.
#[derive(Clone, Debug)]
struct GraphNode {
    class: NodeClass,
    props: Props,
    /// The linear volume of each channel, from `Props`; empty until PipeWire told it.
    channels: Vec<f32>,
    muted: bool,
}

/// The folded graph.
#[derive(Debug, Default)]
pub(crate) struct AudioGraph {
    nodes: BTreeMap<u32, GraphNode>,
    /// Each link's output node and input node.
    links: BTreeMap<u32, (u32, u32)>,
    /// The `node.name` of the default output and input, from the `default` metadata.
    default_names: [Option<String>; 2],
    /// The id of the `default` metadata, while there is one.
    metadata: Option<u32>,
    synced: bool,
}

impl AudioGraph {
    /// A node appeared with `props`: true when the service follows it, and the caller then reads its `Props`.
    pub(crate) fn node_added(&mut self, id: u32, props: Props) -> bool {
        let Some(class) = NodeClass::of(&props) else {
            return false;
        };
        self.nodes.insert(
            id,
            GraphNode {
                class,
                props,
                channels: Vec::new(),
                muted: false,
            },
        );
        true
    }

    /// The node's own properties (its info), which carry more than the registry's: they are added to what it had.
    pub(crate) fn node_info(&mut self, id: u32, props: Props) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.props.extend(props);
        }
    }

    /// The node's `Props`: the linear volume of each channel and the mute, each when the param carried it.
    pub(crate) fn node_props(&mut self, id: u32, channels: Option<Vec<f32>>, muted: Option<bool>) {
        if let Some(node) = self.nodes.get_mut(&id) {
            if let Some(channels) = channels {
                node.channels = channels;
            }
            if let Some(muted) = muted {
                node.muted = muted;
            }
        }
    }

    /// A link appeared from node `output` to node `input`.
    pub(crate) fn link_added(&mut self, id: u32, output: u32, input: u32) {
        self.links.insert(id, (output, input));
    }

    /// The `default` metadata appeared as `id`.
    pub(crate) fn metadata_added(&mut self, id: u32) {
        self.metadata = Some(id);
    }

    /// Whether there is a `default` metadata to write to.
    pub(crate) fn has_metadata(&self) -> bool {
        self.metadata.is_some()
    }

    /// A key of the `default` metadata changed: `value` is its JSON, none when it was removed. A `key` of none clears every key.
    pub(crate) fn metadata_property(&mut self, key: Option<&str>, value: Option<&str>) {
        let slot = match key {
            None => {
                self.default_names = [None, None];
                return;
            }
            Some("default.audio.sink") => 0,
            Some("default.audio.source") => 1,
            Some(_) => return,
        };
        self.default_names[slot] = value.and_then(name_in_json);
    }

    /// A global went: the node, link or metadata it was.
    pub(crate) fn removed(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.links.remove(&id);
        if self.metadata == Some(id) {
            self.metadata = None;
            self.default_names = [None, None];
        }
    }

    /// The core answered the first sync: the graph read so far is the graph.
    pub(crate) fn synced(&mut self) {
        self.synced = true;
    }

    /// The `node.name` and direction of device `id`.
    pub(crate) fn device(&self, id: u32) -> Option<(&str, Flow)> {
        let node = self.nodes.get(&id)?;
        let NodeClass::Device(direction) = node.class else {
            return None;
        };
        Some((node.props.get("node.name").map_or("", String::as_str), direction))
    }

    /// How many channels node `id` has: the length of its `channelVolumes`, zero until PipeWire told it.
    pub(crate) fn channel_count(&self, id: u32) -> usize {
        self.nodes.get(&id).map_or(0, |node| node.channels.len())
    }

    /// What the service reads of the graph.
    pub(crate) fn reading(&self) -> Reading {
        if !self.synced {
            return Reading::without(Reason::Starting);
        }
        let mut reading = Reading::without(Reason::None);
        for (id, node) in &self.nodes {
            let channels: Vec<f64> = node.channels.iter().map(|linear| cubic(f64::from(*linear))).collect();
            let volume = if node.channels.is_empty() {
                0.0
            } else {
                cubic(node.channels.iter().map(|linear| f64::from(*linear)).sum::<f64>() / node.channels.len() as f64)
            };
            let prop = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| node.props.get(*key).filter(|value| !value.is_empty()))
                    .cloned()
                    .unwrap_or_default()
            };
            match node.class {
                NodeClass::Device(direction) => {
                    reading.devices.insert(
                        *id,
                        DeviceReading {
                            name: prop(&["node.name"]),
                            description: prop(&["node.description", "node.nick", "node.name"]),
                            direction,
                            volume,
                            muted: node.muted,
                            channels,
                        },
                    );
                }
                NodeClass::Stream(direction) => {
                    reading.streams.insert(
                        *id,
                        StreamReading {
                            app_name: prop(&["application.name", "node.name"]),
                            app_id: prop(&[
                                "application.id",
                                "pipewire.access.portal.app_id",
                                "application.process.binary",
                            ]),
                            icon_name: prop(&["application.icon-name", "media.icon-name"]),
                            direction,
                            volume,
                            muted: node.muted,
                            target: self.target_of(*id, direction),
                        },
                    );
                }
            }
        }
        let default = |slot: usize, direction: Flow| {
            let name = self.default_names[slot].as_deref()?;
            reading
                .devices
                .iter()
                .find(|(_, device)| device.direction == direction && device.name == name)
                .map(|(id, _)| *id)
        };
        reading.default_output = default(0, Flow::Output);
        reading.default_input = default(1, Flow::Input);
        reading
    }

    /// The device a link joins stream `id` to: the input of a link from a playback stream, the output of a link into a capture stream.
    fn target_of(&self, id: u32, direction: Flow) -> Option<u32> {
        self.links.values().find_map(|&(output, input)| {
            let other = match direction {
                Flow::Output if output == id => input,
                Flow::Input if input == id => output,
                _ => return None,
            };
            matches!(self.nodes.get(&other)?.class, NodeClass::Device(_)).then_some(other)
        })
    }
}

/// The `name` of a metadata value such as `{"name":"alsa_output.pci-0000_00_1f.3.analog-stereo"}`.
fn name_in_json(value: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(value).ok()?;
    Some(value.get("name")?.as_str()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(pairs: &[(&str, &str)]) -> Props {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn sink(name: &str) -> Props {
        props(&[
            ("media.class", "Audio/Sink"),
            ("node.name", name),
            ("node.description", "A sink"),
        ])
    }

    fn synced() -> AudioGraph {
        let mut graph = AudioGraph::default();
        graph.synced();
        graph
    }

    #[test]
    fn nothing_reads_before_the_first_sync() {
        let mut graph = AudioGraph::default();
        assert!(graph.node_added(40, sink("sink-a")));
        assert_eq!(graph.reading(), Reading::without(Reason::Starting));
        graph.synced();
        assert_eq!(graph.reading().reason, Reason::None);
        assert_eq!(graph.reading().devices.len(), 1);
    }

    #[test]
    fn monitors_and_other_nodes_are_left_out() {
        let mut graph = synced();
        assert!(graph.node_added(40, sink("sink-a")));
        assert!(graph.node_added(41, props(&[("media.class", "Audio/Source"), ("node.name", "mic")])));
        assert!(graph.node_added(
            42,
            props(&[("media.class", "Stream/Output/Audio"), ("application.name", "Firefox")])
        ));
        assert!(!graph.node_added(
            43,
            props(&[("media.class", "Stream/Input/Audio"), ("stream.monitor", "true")])
        ));
        assert!(!graph.node_added(44, props(&[("media.class", "Video/Source")])));
        assert!(!graph.node_added(45, props(&[("node.name", "no class")])));
        let reading = graph.reading();
        assert_eq!(reading.devices.keys().copied().collect::<Vec<_>>(), [40, 41]);
        assert_eq!(reading.devices[&41].direction, Flow::Input);
        assert_eq!(reading.devices[&40].description, "A sink");
        assert_eq!(
            reading.devices[&41].description, "mic",
            "a device with no description reads its name"
        );
        assert_eq!(reading.streams.keys().copied().collect::<Vec<_>>(), [42]);
        assert_eq!(reading.streams[&42].app_name, "Firefox");
    }

    #[test]
    fn props_set_the_volume_cubic_and_a_partial_props_keeps_the_rest() {
        let mut graph = synced();
        graph.node_added(40, sink("sink-a"));
        assert_eq!(
            graph.reading().devices[&40].volume,
            0.0,
            "0 until PipeWire told the volume"
        );
        graph.node_props(40, Some(vec![0.125, 0.125]), Some(true));
        let device = &graph.reading().devices[&40];
        assert_eq!((device.volume, device.muted), (0.5, true));
        assert_eq!(device.channels, [0.5, 0.5]);
        assert_eq!(graph.channel_count(40), 2);
        graph.node_props(40, None, Some(false));
        let device = &graph.reading().devices[&40];
        assert_eq!(
            (device.volume, device.muted),
            (0.5, false),
            "a Props without volumes keeps them"
        );
        graph.node_props(40, Some(vec![1.0, 0.0]), None);
        assert_eq!(
            graph.reading().devices[&40].volume,
            0.7937,
            "the cube root of the mean linear volume"
        );
    }

    #[test]
    fn the_default_metadata_names_the_defaults_by_node_name() {
        let mut graph = synced();
        graph.node_added(40, sink("sink-a"));
        graph.node_added(41, sink("sink-b"));
        graph.metadata_added(30);
        assert!(graph.has_metadata());
        graph.metadata_property(Some("default.audio.sink"), Some(r#"{"name":"sink-b"}"#));
        assert_eq!(graph.reading().default_output, Some(41));
        graph.metadata_property(Some("default.configured.audio.sink"), Some(r#"{"name":"sink-a"}"#));
        assert_eq!(
            graph.reading().default_output,
            Some(41),
            "the configured default is not the default"
        );
        graph.metadata_property(Some("default.audio.source"), Some(r#"{"name":"sink-a"}"#));
        assert_eq!(graph.reading().default_input, None, "a sink is no default input");
        graph.metadata_property(Some("default.audio.sink"), Some(r#"{"name":"gone"}"#));
        assert_eq!(
            graph.reading().default_output,
            None,
            "a name no device has is no default"
        );
        graph.metadata_property(Some("default.audio.sink"), Some(r#"{"name":"sink-a"}"#));
        graph.metadata_property(None, None);
        assert_eq!(
            graph.reading().default_output,
            None,
            "clearing the metadata clears the defaults"
        );
        graph.metadata_property(Some("default.audio.sink"), Some(r#"{"name":"sink-a"}"#));
        graph.removed(30);
        assert!(!graph.has_metadata());
        assert_eq!(
            graph.reading().default_output,
            None,
            "the metadata going takes the defaults"
        );
    }

    #[test]
    fn a_stream_targets_the_device_it_is_linked_to() {
        let mut graph = synced();
        graph.node_added(40, sink("sink-a"));
        graph.node_added(41, props(&[("media.class", "Audio/Source"), ("node.name", "mic")]));
        graph.node_added(50, props(&[("media.class", "Stream/Output/Audio")]));
        graph.node_added(51, props(&[("media.class", "Stream/Input/Audio")]));
        graph.link_added(60, 50, 40);
        graph.link_added(61, 41, 51);
        let reading = graph.reading();
        assert_eq!(reading.streams[&50].target, Some(40));
        assert_eq!(reading.streams[&51].target, Some(41));
        graph.removed(60);
        assert_eq!(graph.reading().streams[&50].target, None);
    }

    #[test]
    fn a_removed_node_goes_and_its_links_with_it() {
        let mut graph = synced();
        graph.node_added(40, sink("sink-a"));
        graph.node_added(50, props(&[("media.class", "Stream/Output/Audio")]));
        graph.link_added(60, 50, 40);
        graph.removed(40);
        let reading = graph.reading();
        assert!(reading.devices.is_empty());
        assert_eq!(
            reading.streams[&50].target, None,
            "a link to a device that went joins nothing"
        );
        assert_eq!(graph.device(40), None);
    }

    #[test]
    fn a_node_reads_its_info_over_the_registrys_props_and_app_ids_fall_back() {
        let mut graph = synced();
        graph.node_added(
            50,
            props(&[("media.class", "Stream/Output/Audio"), ("node.name", "mpv")]),
        );
        assert_eq!(
            graph.reading().streams[&50].app_name,
            "mpv",
            "no application name reads the node's"
        );
        graph.node_info(
            50,
            props(&[
                ("application.name", "mpv Media Player"),
                ("application.process.binary", "mpv"),
                ("media.icon-name", "mpv"),
            ]),
        );
        let stream = &graph.reading().streams[&50];
        assert_eq!(
            (
                stream.app_name.as_str(),
                stream.app_id.as_str(),
                stream.icon_name.as_str()
            ),
            ("mpv Media Player", "mpv", "mpv")
        );
    }
}
