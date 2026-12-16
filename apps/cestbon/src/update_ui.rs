//! 更新任务独立于弹窗；关闭后可从任一入口查看同一次下载。
use crate::{AppWindow, SoftwareUpdate, UpdateAction as Action, UpdatePhase as Phase, update};
use slint::ComponentHandle;
use tokio::{runtime::Handle, sync::mpsc};

pub fn wire(ui: &AppWindow, handle: &Handle) {
    let (tx, rx) = mpsc::channel(2);
    handle.spawn(run(ui.as_weak(), rx));
    bind(ui, tx);
}

pub(super) fn bind(ui: &AppWindow, tx: mpsc::Sender<Action>) {
    let panel = ui.global::<SoftwareUpdate>();
    panel.set_current_version(update::VERSION.into());
    let weak = ui.as_weak();
    panel.on_action(move |action| {
        let Some(ui) = weak.upgrade() else { return };
        let panel = ui.global::<SoftwareUpdate>();
        // 在本次点击中就切换状态，避免重复提交、跳过校验或在安装时退出。
        let (phase, message) = match (panel.get_phase(), action) {
            (Phase::Idle | Phase::Current | Phase::Failed | Phase::Available, Action::Check) => {
                panel.set_target_version(Default::default());
                panel.set_notes(Default::default());
                (Phase::Checking, "正在获取 GitHub Releases 上的最新正式版。")
            }
            (Phase::Available, Action::Download) => {
                panel.set_progress(0.0);
                (Phase::Downloading, "正在连接 GitHub…")
            }
            (Phase::Downloading, Action::Cancel) => (Phase::Cancelling, "正在取消下载…"),
            (Phase::Ready, Action::Discard) => (Phase::Idle, ""),
            (Phase::Ready, Action::Install) => (
                Phase::Installing,
                "请在系统弹窗中授权。安装结束前请保持 Cestbon 运行。",
            ),
            _ => return,
        };
        if tx.try_send(action).is_ok() {
            panel.set_phase(phase);
            panel.set_message(message.into());
        } else {
            panel.set_phase(Phase::Failed);
            panel.set_message("更新任务不可用，请重启 Cestbon。".into());
        }
    });
}

fn size(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
}

fn status(weak: &slint::Weak<AppWindow>, phase: Phase, message: impl Into<String>) {
    let message = message.into();
    let _ = weak.upgrade_in_event_loop(move |ui| {
        let panel = ui.global::<SoftwareUpdate>();
        panel.set_phase(phase);
        panel.set_message(message.into());
    });
}

async fn run(weak: slint::Weak<AppWindow>, mut rx: mpsc::Receiver<Action>) {
    let mut available = None;
    let mut verified: Option<update::VerifiedPackage> = None;
    while let Some(action) = rx.recv().await {
        match action {
            Action::Check => {
                available = None;
                match update::check().await {
                    Ok(Some(update)) => {
                        let version = update.version.clone();
                        let notes = update.notes.clone();
                        let total = update.size;
                        available = Some(update);
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            let panel = ui.global::<SoftwareUpdate>();
                            panel.set_notes(notes.into());
                            panel.set_target_version(version.into());
                            panel.set_size(size(total).into());
                            panel.set_phase(Phase::Available);
                            panel.set_message(
                                "下载 Arch Linux x86_64 安装包，校验通过后再确认安装。".into(),
                            );
                        });
                    }
                    Ok(None) => status(&weak, Phase::Current, "没有可用的更新。"),
                    Err(error) => status(&weak, Phase::Failed, error),
                }
            }
            Action::Download => {
                let Some(update) = &available else { continue };
                let total = update.size;
                let download = update.download(|bytes| {
                    if bytes == total {
                        status(
                            &weak,
                            Phase::Verifying,
                            "正在核对 SHA-256、包名、版本和架构。",
                        );
                    } else {
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            let panel = ui.global::<SoftwareUpdate>();
                            panel.set_progress(bytes as f32 / total as f32);
                            panel.set_message(
                                format!(
                                    "{} / {}    {}%",
                                    size(bytes),
                                    size(total),
                                    bytes * 100 / total
                                )
                                .into(),
                            );
                        });
                    }
                });
                // 下载期间唯一可用的操作是取消。丢弃 future 会立即关闭响应和临时文件。
                tokio::select! {
                    biased;
                    _ = rx.recv() => status(&weak, Phase::Available, "下载已取消。"),
                    result = download => match result {
                        Ok(package) => {
                            verified = Some(package);
                            status(&weak, Phase::Ready, "校验通过。确认后将通过系统授权运行 pacman -U 安装更新。");
                        }
                        Err(error) => status(&weak, Phase::Failed, error),
                    }
                }
            }
            Action::Cancel => {
                // 最后一块数据到达时用户可能恰好按下了取消。
                verified = None;
                status(&weak, Phase::Available, "下载已取消。");
            }
            Action::Discard => {
                verified = None;
                available = None;
            }
            Action::Install => {
                let Some(package) = &verified else { continue };
                match package.install().await {
                    Ok(()) => {
                        verified = None;
                        status(
                            &weak,
                            Phase::Installed,
                            "请退出并重新打开 Cestbon，以使用新版本。",
                        );
                    }
                    Err(error) => status(&weak, Phase::Ready, error),
                }
            }
        }
    }
}
