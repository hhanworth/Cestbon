//! Maps application output state to the settings page. The UI never enumerates
//! a device or opens a stream; the selected value is a stable ID, not a label.
use crate::{AppWindow, AudioOutput, StreamingAudio, local_io::Preference};
use cestbon_application::{
    ApplicationService, DeviceDiscovery, LocalCommand, OutputRecovery, OutputSnapshot,
    StreamingQuality,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::sync::Arc;
use tokio::sync::mpsc;
pub fn wire(ui: &AppWindow, service: ApplicationService, preferences: mpsc::Sender<Preference>) {
    let weak = ui.as_weak();
    ui.global::<AudioOutput>().on_refresh(move || {
        if let Err(e) = service.try_dispatch(LocalCommand::RefreshOutputs)
            && let Some(ui) = weak.upgrade()
        {
            ui.set_action_error(e.to_string().into());
        }
    });
    let weak = ui.as_weak();
    let quality_preferences = preferences.clone();
    ui.global::<StreamingAudio>()
        .on_select_quality(move |index| {
            let quality = match index {
                0 => StreamingQuality::HighQuality,
                1 => StreamingQuality::Lossless,
                2 => StreamingQuality::HiResLossless,
                _ => return,
            };
            if let Err(error) = quality_preferences.try_send(Preference::StreamingQuality(quality))
                && let Some(ui) = weak.upgrade()
            {
                ui.set_action_error(error.to_string().into());
            }
        });
    let weak = ui.as_weak();
    ui.global::<AudioOutput>().on_select_device(move |id| {
        let id = (!id.is_empty()).then(|| id.to_string());
        if let Err(e) = preferences.try_send(Preference::Output(id))
            && let Some(ui) = weak.upgrade()
        {
            ui.set_action_error(e.to_string().into());
        }
    });
}
pub fn publish_quality(ui: &AppWindow, quality: StreamingQuality) {
    ui.global::<StreamingAudio>()
        .set_quality_index(match quality {
            StreamingQuality::HighQuality => 0,
            StreamingQuality::Lossless => 1,
            StreamingQuality::HiResLossless => 2,
        });
}
fn choices(s: &OutputSnapshot) -> (Vec<SharedString>, Vec<SharedString>, i32) {
    let mut names = vec![SharedString::from("跟随系统默认设备")];
    let mut ids = vec![SharedString::new()];
    let mut current = None;
    let mut count = std::collections::HashMap::new();
    for dev in s.devices.iter() {
        *count.entry(dev.name.as_str()).or_insert(0usize) += 1;
    }
    for dev in s.devices.iter() {
        if s.preferred.as_deref() == Some(&dev.id) {
            current = Some(ids.len() as i32);
        }
        names.push(if count[dev.name.as_str()] > 1 {
            format!(
                "{} · {}",
                dev.name,
                dev.id.strip_prefix("pipewire:").unwrap_or(&dev.id)
            )
            .into()
        } else {
            dev.name.as_str().into()
        });
        ids.push(dev.id.as_str().into());
    }
    if let Some(pref) = &s.preferred
        && current.is_none()
    {
        current = Some(ids.len() as i32);
        names.push(format!("已选设备 · {pref}").into());
        ids.push(pref.as_str().into());
    }
    (names, ids, current.unwrap_or(0))
}
fn status(s: &OutputSnapshot) -> String {
    let mut text = match &s.discovery {
        DeviceDiscovery::Unqueried => "打开设置时读取 PipeWire 设备".into(),
        DeviceDiscovery::Loading => "正在读取 PipeWire 设备…".into(),
        DeviceDiscovery::Ready if s.devices.is_empty() => "尚未找到可选择的输出设备".into(),
        DeviceDiscovery::Ready => format!("{} 个可选输出", s.devices.len()),
        DeviceDiscovery::Failed(e) => format!("设备读取失败：{e}"),
    };
    if let Some(o) = &s.active {
        let name = if s.preferred.is_none() {
            "系统默认输出"
        } else {
            &o.device.name
        };
        text.push_str(&format!(
            " · {name} · {} Hz / {} 声道",
            o.sample_rate, o.channels
        ));
    } else if s.discovery == DeviceDiscovery::Ready
        && let Some(id) = s.preferred.as_deref()
        && !s.devices.iter().any(|d| d.id == id)
    {
        text.push_str(" · 所选设备未连接");
    }
    match s.recovery {
        OutputRecovery::Idle => {}
        OutputRecovery::Retrying(n) => text.push_str(&format!(" · 正在恢复输出（{n}/3）")),
        OutputRecovery::Exhausted => text.push_str(" · 未能恢复，可重试播放或选择其他输出"),
    }
    if s.health.xruns > 0 {
        text.push_str(&format!(" · Xrun {}", s.health.xruns));
    }
    if s.health.reroutes > 0 {
        text.push_str(&format!(" · 系统已更换路由 {} 次", s.health.reroutes));
    }
    if s.health.realtime_denied {
        text.push_str(" · 无实时优先级");
    }
    text
}
pub fn publish(ui: &AppWindow, s: &OutputSnapshot, prev: &OutputSnapshot) {
    let vm = ui.global::<AudioOutput>();
    if s.active.is_some()
        && prev.active.is_none()
        && matches!(s.discovery, DeviceDiscovery::Unqueried)
    {
        vm.invoke_refresh();
    }
    if !Arc::ptr_eq(&s.devices, &prev.devices) || s.preferred != prev.preferred {
        let (names, ids, selected) = choices(s);
        vm.set_names(ModelRc::new(VecModel::from(names)));
        vm.set_ids(ModelRc::new(VecModel::from(ids)));
        vm.set_selected_index(selected);
    }
    if s.discovery != prev.discovery
        || s.active != prev.active
        || s.recovery != prev.recovery
        || s.health != prev.health
        || s.preferred != prev.preferred
        || !Arc::ptr_eq(&s.devices, &prev.devices)
    {
        vm.set_refreshing(s.discovery == DeviceDiscovery::Loading);
        vm.set_status(status(s).into());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use cestbon_application::OutputDevice;
    #[test]
    fn duplicate_labels_and_absent_selected_device_preserve_identity() {
        let mut s = OutputSnapshot {
            preferred: Some("pipewire:b".into()),
            devices: vec![
                OutputDevice {
                    id: "pipewire:a".into(),
                    name: "DAC".into(),
                },
                OutputDevice {
                    id: "pipewire:b".into(),
                    name: "DAC".into(),
                },
            ]
            .into(),
            discovery: DeviceDiscovery::Ready,
            ..Default::default()
        };
        let (n, ids, i) = choices(&s);
        assert_ne!(n[1], n[2]);
        assert_eq!(ids[i as usize], "pipewire:b");
        s.devices = Arc::default();
        let (_, ids, i) = choices(&s);
        assert_eq!(ids[i as usize], "pipewire:b");
        assert!(status(&s).contains("未连接"));
    }
}
