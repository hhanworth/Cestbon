//! 目录选择和重新扫描的 Slint 入口，文件处理交给 LocalIo。
use crate::{
    AppWindow,
    local_io::{LibraryRequest, LocalIo, path_from_uri},
    publish_ui_error,
};
use ashpd::desktop::{
    ResponseError,
    file_chooser::{OpenFileRequest, SelectedFiles},
};
use slint::ComponentHandle;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{runtime::Handle, sync::mpsc};

/// 接入 `choose-library` 和 `rescan`；回调只提交有界请求，不执行文件 I/O。
pub fn wire(ui: &AppWindow, handle: &Handle, local_io: &LocalIo) {
    let requests = local_io.library.clone();
    let weak = ui.as_weak();
    let handle = handle.clone();
    let selecting = Arc::new(AtomicBool::new(false));
    ui.on_choose_library(move || {
        if selecting.swap(true, Ordering::Relaxed) {
            return;
        }
        let selecting = selecting.clone();
        let requests = requests.clone();
        let weak = weak.clone();
        handle.spawn(async move {
            let result = match choose_directory().await {
                Ok(Some(path)) => submit(&requests, LibraryRequest::Directory(path)),
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            };
            selecting.store(false, Ordering::Relaxed);
            if let Err(error) = result {
                publish_ui_error(&weak, error);
            }
        });
    });
    let requests = local_io.library.clone();
    let weak = ui.as_weak();
    ui.on_rescan(move || {
        if let Err(error) = submit(&requests, LibraryRequest::Rescan) {
            publish_ui_error(&weak, error);
        }
    });
}

fn submit(requests: &mpsc::Sender<LibraryRequest>, request: LibraryRequest) -> Result<(), String> {
    requests.try_send(request).map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => "已有目录扫描请求，请稍后重试".into(),
        mpsc::error::TrySendError::Closed(_) => "应用已停止接收目录扫描请求".into(),
    })
}

fn directory_request() -> OpenFileRequest {
    SelectedFiles::open_file()
        .title("选择音乐目录")
        .accept_label("导入目录")
        .directory(true)
        .multiple(false)
}

async fn choose_directory() -> Result<Option<PathBuf>, String> {
    let response = match directory_request().send().await {
        Ok(request) => request.response(),
        Err(error) => Err(error),
    };
    directory_from_response(response)
}

fn directory_from_response(
    response: Result<SelectedFiles, ashpd::Error>,
) -> Result<Option<PathBuf>, String> {
    match response {
        Ok(files) => files
            .uris()
            .first()
            .map(|uri| path_from_uri(uri.as_str()))
            .transpose(),
        Err(ashpd::Error::Response(ResponseError::Cancelled))
        | Err(ashpd::Error::Portal(ashpd::PortalError::Cancelled(_))) => Ok(None),
        Err(error) => Err(format!("无法打开目录选择器：{error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_the_directory_picker_is_not_an_error() {
        assert!(
            directory_from_response(Err(ashpd::Error::Response(ResponseError::Cancelled)))
                .unwrap()
                .is_none()
        );
        assert!(
            directory_from_response(Err(ashpd::Error::Portal(ashpd::PortalError::Cancelled(
                "用户取消".into(),
            ))))
            .unwrap()
            .is_none()
        );
        assert!(
            directory_from_response(Err(ashpd::Error::Response(ResponseError::Other)))
                .unwrap_err()
                .contains("无法打开目录选择器")
        );
    }

    #[test]
    fn scan_requests_are_bounded_and_closed_requests_are_visible() {
        let (sender, mut receiver) = mpsc::channel(1);
        submit(&sender, LibraryRequest::Rescan).unwrap();
        assert!(
            submit(&sender, LibraryRequest::Rescan)
                .unwrap_err()
                .contains("稍后重试")
        );
        assert!(matches!(
            receiver.try_recv().unwrap(),
            LibraryRequest::Rescan
        ));
        drop(receiver);
        assert!(
            submit(&sender, LibraryRequest::Rescan)
                .unwrap_err()
                .contains("停止")
        );
    }
}

#[cfg(test)]
#[path = "local_portal_tests.rs"]
mod portal_tests;
