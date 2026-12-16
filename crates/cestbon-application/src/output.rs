//! Published output settings and the retained position during a bounded rebuild.
pub use cestbon_audio::{OutputDevice, OutputFormat, OutputHealth};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum DeviceDiscovery {
    #[default]
    Unqueried,
    Loading,
    Ready,
    Failed(String),
}
/// An automatic rebuild is finite. Exhaustion retains the checkpoint for a
/// manual retry or an explicit route change; Stop discards it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OutputRecovery {
    #[default]
    Idle,
    Retrying(u8),
    Exhausted,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OutputSnapshot {
    /// `None` follows the PipeWire default; an unavailable saved ID is retained.
    pub preferred: Option<String>,
    pub devices: Arc<[OutputDevice]>,
    pub discovery: DeviceDiscovery,
    pub active: Option<OutputFormat>,
    pub health: OutputHealth,
    pub recovery: OutputRecovery,
}
pub(super) const DELAYS: [Duration; 3] = [
    Duration::from_millis(300),
    Duration::from_secs(1),
    Duration::from_secs(3),
];
#[derive(Clone, Copy)]
pub(super) struct Checkpoint {
    pub position: i64,
    pub paused: bool,
    pub record: bool,
    pub seek: bool,
}
#[derive(Clone, Copy)]
pub(super) struct Rebuild {
    pub point: Checkpoint,
    pub attempted: u8,
    pub due: Option<Instant>,
}
