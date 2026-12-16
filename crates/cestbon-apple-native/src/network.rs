//! Native libcurl transport policy. Only libhybris's symbol resolution sees
//! this hook; host HTTP clients and the process environment are unchanged.
use crate::NativeError;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_long, c_void},
    sync::{Arc, Mutex, OnceLock, Weak},
};
// CURLOPT values from the fixed libcurl C ABI. LONG and callback options
// use distinct argument types in the variadic setter.
const NOPROGRESS: c_int = 43;
const SSL_VERIFYPEER: c_int = 64;
const SSL_VERIFYHOST: c_int = 81;
const TIMEOUT_MS: c_int = 155;
const CONNECTTIMEOUT_MS: c_int = 156;
const CAINFO: c_int = 10065;
const XFERINFOFUNCTION: c_int = 20219;
const XFERINFODATA: c_int = 10057;
const RESPONSE_CODE: c_int = 0x200002;
pub(crate) type Setopt = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
pub(crate) type Perform = unsafe extern "C" fn(*mut c_void) -> c_int;
pub(crate) type GetInfo = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
struct Network {
    setopt: Setopt,
    perform: Perform,
    getinfo: GetInfo,
    ca: CString,
}
static NETWORK: OnceLock<Network> = OnceLock::new();
struct Transfer {
    interaction: Weak<crate::auth::AuthInteraction>,
    login: bool,
    status: Mutex<Option<(i32, u16)>>,
}
static ACTIVE: Mutex<Option<Arc<Transfer>>> = Mutex::new(None);
pub(crate) fn install(
    setopt: Setopt,
    perform: Perform,
    getinfo: GetInfo,
) -> Result<(), NativeError> {
    let path = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/ssl/cert.pem",
        "/etc/pki/tls/certs/ca-bundle.crt",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).is_file())
    .ok_or_else(|| NativeError::Initialization("system CA bundle is missing".into()))?;
    NETWORK
        .set(Network {
            setopt,
            perform,
            getinfo,
            ca: CString::new(path).map_err(|_| NativeError::Unavailable)?,
        })
        .map_err(|_| NativeError::RestartRequired)
}
pub(crate) struct TransferScope(Arc<Transfer>);
impl TransferScope {
    pub(crate) fn status(&self) -> Option<(i32, u16)> {
        *self.0.status.lock().ok()?
    }
}
impl Drop for TransferScope {
    fn drop(&mut self) {
        if let Ok(mut slot) = ACTIVE.lock()
            && slot
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &self.0))
        {
            *slot = None;
        }
    }
}
pub(crate) fn begin(
    attempt: &Arc<crate::auth::AuthInteraction>,
) -> Result<TransferScope, NativeError> {
    let transfer = Arc::new(Transfer {
        interaction: Arc::downgrade(attempt),
        login: !attempt.is_playback(),
        status: Mutex::new(None),
    });
    *ACTIVE.lock().map_err(|_| NativeError::Unavailable)? = Some(transfer.clone());
    Ok(TransferScope(transfer))
}
unsafe extern "C" fn progress(data: *mut c_void, _: i64, _: i64, _: i64, _: i64) -> c_int {
    if data.is_null() {
        return 0;
    }
    // 安全边界：perform 的 Arc 在同步 curl 调用结束前存活，进度只读取该次请求的取消状态。
    let transfer = unsafe { &*data.cast::<Transfer>() };
    i32::from(
        transfer
            .interaction
            .upgrade()
            .is_some_and(|i| i.is_cancelled()),
    )
}
unsafe extern "C" fn perform(handle: *mut c_void) -> c_int {
    let Some(n) = NETWORK.get() else {
        return 2;
    };
    let transfer = ACTIVE.lock().ok().and_then(|active| active.clone());
    let login = transfer.as_ref().is_some_and(|t| t.login);
    // SAFETY: native libcurl owns handle and calls us with its easy handle.
    // Values and option types match curl.h; n and its CA path have process lifetime.
    unsafe {
        for (option, value) in [
            (SSL_VERIFYPEER, 1),
            (SSL_VERIFYHOST, 2),
            (TIMEOUT_MS, 30_000),
            (CONNECTTIMEOUT_MS, if login { 8_000 } else { 15_000 }),
            (NOPROGRESS, 0),
        ] {
            let status = (n.setopt)(handle, option, value as c_long);
            if status != 0 {
                return status;
            }
        }
        let status = (n.setopt)(handle, CAINFO, n.ca.as_ptr());
        if status != 0 {
            return status;
        }
        let data = transfer.as_ref().map_or(std::ptr::null(), |transfer| {
            Arc::as_ptr(transfer).cast::<c_void>()
        });
        let status = (n.setopt)(handle, XFERINFODATA, data);
        if status != 0 {
            return status;
        }
        let status = (n.setopt)(
            handle,
            XFERINFOFUNCTION,
            progress as unsafe extern "C" fn(*mut c_void, i64, i64, i64, i64) -> c_int,
        );
        if status != 0 {
            let _ = (n.setopt)(handle, XFERINFODATA, std::ptr::null::<c_void>());
            return status;
        }
        let status = (n.perform)(handle);
        if login
            && status == 0
            && let Some(attempt) = transfer.as_ref().and_then(|t| t.interaction.upgrade())
        {
            attempt.transfers.send_replace(());
        }
        let mut http: c_long = 0;
        if (n.getinfo)(handle, RESPONSE_CODE, &mut http as *mut c_long) == 0
            && let Ok(http) = u16::try_from(http)
            && let Some(transfer) = &transfer
            && let Ok(mut result) = transfer.status.lock()
        {
            *result = Some((status, http));
        }
        let _ = (n.setopt)(handle, XFERINFODATA, std::ptr::null::<c_void>());
        status
    }
}
pub(crate) unsafe extern "C" fn hook(
    symbol: *const c_char,
    _requester: *const c_char,
) -> *mut c_void {
    if symbol.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: libhybris provides a NUL-terminated symbol name for this call.
    if unsafe { CStr::from_ptr(symbol) }.to_bytes() == b"curl_easy_perform" {
        perform as *mut c_void
    } else {
        std::ptr::null_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_without_interaction_continues() {
        // 安全边界：空上下文表示此次传输没有需要检查的交互取消状态。
        assert_eq!(unsafe { progress(std::ptr::null_mut(), 0, 0, 0, 0) }, 0);
    }
    #[test]
    fn transfer_keeps_its_own_cancellation_after_scope_changes() {
        let first = crate::auth::AuthInteraction::for_playback();
        let scope = begin(&first).unwrap();
        let transfer = scope.0.clone();
        drop(scope);
        let second = crate::auth::AuthInteraction::for_playback();
        let _next = begin(&second).unwrap();
        second.cancel();
        let data = Arc::as_ptr(&transfer).cast_mut().cast();
        // 安全边界：测试 Arc 与 perform 相同地持有进度上下文。
        assert_eq!(unsafe { progress(data, 0, 0, 0, 0) }, 0);
        first.cancel();
        assert_eq!(unsafe { progress(data, 0, 0, 0, 0) }, 1);
    }
}
