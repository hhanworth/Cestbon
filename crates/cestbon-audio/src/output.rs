//! PipeWire discovery is explicit: CPAL's host is a snapshot of the graph, so
//! each refresh or stream rebuild gets a fresh host and resolves the stable ID.
use super::AudioError;
use cpal::{
    Device, DeviceDirection, DeviceId, ErrorKind, HostId,
    traits::{DeviceTrait, HostTrait},
};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

/// Output-side identifier (including its host prefix) and user-visible name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}
/// Actual stream format; the default route is a policy choice, not a physical sink ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputFormat {
    pub device: OutputDevice,
    pub sample_rate: u32,
    pub channels: u16,
}
/// Monotonic counters for one live output stream. A denied scheduling promotion
/// is observable, but does not imply that playback has stopped.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OutputHealth {
    pub xruns: u64,
    pub reroutes: u64,
    pub realtime_denied: bool,
}
fn describe(d: &Device) -> Result<OutputDevice, AudioError> {
    let id = d.id().map_err(cpal_error)?;
    let description = d.description().map_err(cpal_error)?;
    let name = description.name();
    Ok(OutputDevice {
        id: id.to_string(),
        name: if name.is_empty() || name == "unknown" {
            id.id()
        } else {
            name
        }
        .to_owned(),
    })
}
fn targets(host: &cpal::Host) -> Result<Vec<(Device, OutputDevice)>, AudioError> {
    let mut out = Vec::new();
    for d in host.output_devices().map_err(cpal_error)? {
        // CPAL 0.18's PipeWire adapter labels sinks/duplex nodes Duplex. Its
        // Output-only entries are the synthetic default and other clients' streams.
        if d.description().map_err(cpal_error)?.direction() != DeviceDirection::Duplex {
            continue;
        }
        if d.id().map_err(cpal_error)?.id() == "sink_default" {
            continue;
        }
        let choice = describe(&d)?;
        out.push((d, choice));
    }
    Ok(out)
}
/// Lists concrete playback sinks only. The follow-default option is always
/// represented by `None`, separately from this list.
pub fn output_devices() -> Result<Vec<OutputDevice>, AudioError> {
    let host = cpal::host_from_id(HostId::PipeWire).map_err(cpal_error)?;
    let mut result: Vec<_> = targets(&host)?.into_iter().map(|(_, d)| d).collect();
    result.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Ok(result)
}
pub(super) fn resolve(
    host: &cpal::Host,
    requested: Option<&str>,
) -> Result<(Device, OutputDevice), AudioError> {
    match requested {
        None => {
            let d = host
                .default_output_device()
                .ok_or_else(|| AudioError::OutputUnavailable {
                    message: "没有默认 PipeWire 输出".into(),
                })?;
            let info = describe(&d)?;
            Ok((d, info))
        }
        Some(raw) => {
            let id = raw.parse::<DeviceId>().map_err(cpal_error)?;
            if id.host() != HostId::PipeWire {
                return Err(AudioError::UnsupportedFormat {
                    message: "所选设备不是 PipeWire 输出".into(),
                });
            }
            targets(host)?
                .into_iter()
                .find(|(_, choice)| choice.id == raw)
                .ok_or_else(|| AudioError::OutputUnavailable {
                    message: "所选 PipeWire 输出未连接".into(),
                })
        }
    }
}
pub(super) fn cpal_error(e: cpal::Error) -> AudioError {
    if matches!(
        e.kind(),
        ErrorKind::DeviceBusy
            | ErrorKind::HostUnavailable
            | ErrorKind::DeviceNotAvailable
            | ErrorKind::StreamInvalidated
    ) {
        AudioError::OutputUnavailable {
            message: e.to_string(),
        }
    } else {
        AudioError::Output {
            message: e.to_string(),
        }
    }
}
/// Error callbacks only update counters/flags. Nonterminal diagnostics must not
/// silence a healthy stream or restart its media clock.
#[derive(Default)]
pub(super) struct StreamEvents {
    failure: AtomicU8,
    pub xruns: AtomicU64,
    pub reroutes: AtomicU64,
    pub rt_denied: std::sync::atomic::AtomicBool,
}
impl StreamEvents {
    pub fn report(&self, kind: ErrorKind) {
        match kind {
            ErrorKind::Xrun => {
                self.xruns.fetch_add(1, Ordering::Relaxed);
            }
            ErrorKind::DeviceChanged => {
                self.reroutes.fetch_add(1, Ordering::Relaxed);
            }
            ErrorKind::RealtimeDenied => self.rt_denied.store(true, Ordering::Relaxed),
            ErrorKind::DeviceNotAvailable
            | ErrorKind::StreamInvalidated
            | ErrorKind::HostUnavailable => {
                self.failure.fetch_max(2, Ordering::Release);
            }
            _ => {
                self.failure.fetch_max(1, Ordering::Release);
            }
        }
    }
    pub fn take_error(&self) -> Option<AudioError> {
        match self.failure.swap(0, Ordering::AcqRel) {
            0 => None,
            2 => Some(AudioError::OutputUnavailable {
                message: "PipeWire 输出已断开".into(),
            }),
            _ => Some(AudioError::StreamFailed),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transient_notifications_preserve_stream_but_disconnect_requires_rebuild() {
        let events = StreamEvents::default();
        events.report(ErrorKind::Xrun);
        events.report(ErrorKind::RealtimeDenied);
        events.report(ErrorKind::DeviceChanged);
        assert!(events.take_error().is_none());
        assert_eq!(events.xruns.load(Ordering::Relaxed), 1);
        assert_eq!(events.reroutes.load(Ordering::Relaxed), 1);
        assert!(events.rt_denied.load(Ordering::Relaxed));
        events.report(ErrorKind::DeviceNotAvailable);
        events.report(ErrorKind::BackendError);
        assert!(matches!(
            events.take_error(),
            Some(AudioError::OutputUnavailable { .. })
        ));
        assert!(events.take_error().is_none());
    }
}
