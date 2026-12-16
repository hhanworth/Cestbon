//! 固定资料库授权 C ABI，句柄只由原生调用线程持有。
use crate::{NativeError, library_access::AccessCommand};
use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
};
#[repr(C)]
#[derive(Default)]
struct Report {
    done: u32,
    length: u32,
    status: i32,
}
pub(super) struct Api {
    start: unsafe extern "C" fn(*mut c_void, *const c_char, u64, *mut *mut c_void) -> c_int,
    poll: unsafe extern "C" fn(*mut c_void, *mut c_char, u32, *mut Report) -> c_int,
    close: unsafe extern "C" fn(*mut c_void) -> c_int,
}
impl Api {
    pub(super) unsafe fn resolve(
        mut get: impl FnMut(&CStr) -> Option<*mut c_void>,
    ) -> Option<Self> {
        // SAFETY: 三个符号均来自同一份 shim/api.h 所定义的 C ABI。
        unsafe {
            Some(Self {
                start: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(
                        *mut c_void,
                        *const c_char,
                        u64,
                        *mut *mut c_void,
                    ) -> c_int,
                >(get(c"cestbon_library_access_start")?),
                poll: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *mut c_char, u32, *mut Report) -> c_int,
                >(get(c"cestbon_library_access_poll")?),
                close: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> c_int>(
                    get(c"cestbon_library_access_close")?,
                ),
            })
        }
    }
}
pub(super) struct AccessState {
    api: Option<Api>,
    next: u64,
    requests: HashMap<u64, *mut c_void>,
}
fn error(code: i32) -> NativeError {
    NativeError::MediaSource(format!("Apple 资料库授权请求失败（{code}）"))
}
impl AccessState {
    pub(super) fn new(api: Option<Api>) -> Self {
        Self {
            api,
            next: 0,
            requests: HashMap::new(),
        }
    }
    pub(super) fn execute(&mut self, account: Option<*mut c_void>, command: AccessCommand) {
        let Some(api) = &self.api else {
            command.fail(NativeError::MissingSymbol(
                "cestbon_library_access_start".into(),
            ));
            return;
        };
        match command {
            AccessCommand::Start(assertion, accepted, reply) => {
                if reply.is_closed() {
                    return;
                }
                let result = (|| {
                    let account = account.ok_or(NativeError::AccountUnavailable)?;
                    if self.requests.len() >= 2 {
                        return Err(NativeError::Busy);
                    }
                    let id = self.next.checked_add(1).ok_or(NativeError::Unavailable)?;
                    let assertion = CString::new(assertion).map_err(|_| error(-1))?;
                    let mut request = std::ptr::null_mut();
                    // SAFETY: 账号上下文及输出句柄均由当前原生线程独占。
                    let status =
                        unsafe { (api.start)(account, assertion.as_ptr(), accepted, &mut request) };
                    if status != 0 || request.is_null() {
                        return Err(error(status));
                    }
                    self.next = id;
                    self.requests.insert(id, request);
                    Ok(id)
                })();
                if let Err(Ok(id)) = reply.send(result)
                    && let Some(request) = self.requests.remove(&id)
                {
                    // SAFETY: 尚未交付的请求仍由当前线程持有。
                    let status = unsafe { (api.close)(request) };
                    if status != 0 {
                        eprintln!("Apple 资料库授权请求释放失败（{status}）");
                    }
                }
            }
            AccessCommand::Poll(id, reply) => {
                if reply.is_closed() {
                    return;
                }
                let result = (|| {
                    let request = *self.requests.get(&id).ok_or(NativeError::Cancelled)?;
                    let mut report = Report::default();
                    // SAFETY: 首次轮询仅返回 POD 状态，不接收资料库授权字节。
                    let status =
                        unsafe { (api.poll)(request, std::ptr::null_mut(), 0, &mut report) };
                    if status != 0 {
                        return Err(error(status));
                    }
                    if report.done == 0 {
                        return Ok(None);
                    }
                    if report.status != 200 {
                        return Err(error(report.status));
                    }
                    if report.length > 65536 {
                        return Err(error(-8));
                    }
                    let mut bytes = vec![0u8; report.length as usize];
                    if !bytes.is_empty() {
                        // SAFETY: 容量对应已完成请求返回的固定长度，所有者线程串行复制。
                        let status = unsafe {
                            (api.poll)(
                                request,
                                bytes.as_mut_ptr().cast(),
                                report.length,
                                &mut report,
                            )
                        };
                        if status != 0 {
                            return Err(error(status));
                        }
                    }
                    String::from_utf8(bytes).map(Some).map_err(|_| error(-12))
                })();
                let _ = reply.send(result);
            }
            AccessCommand::Close(id, reply) => {
                let mut result = Ok(());
                if let Some(request) = self.requests.remove(&id) {
                    // SAFETY: 句柄已经从所有者集合取出，且只释放一次。
                    let status = unsafe { (api.close)(request) };
                    if status != 0 {
                        result = Err(error(status));
                    }
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                } else if let Err(error) = result {
                    eprintln!("Apple 资料库授权请求释放失败：{error}");
                }
            }
        }
    }
    pub(super) fn close_all(&mut self) -> Result<(), NativeError> {
        let mut failure = None;
        if let Some(api) = &self.api {
            for (_, request) in self.requests.drain() {
                // SAFETY: 退出账号先取消其全部资料库授权请求，再释放账号上下文。
                let status = unsafe { (api.close)(request) };
                if status != 0 {
                    failure.get_or_insert_with(|| error(status));
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    struct Fake {
        polls: usize,
        status: i32,
    }
    unsafe extern "C" fn start(
        _: *mut c_void,
        assertion: *const c_char,
        accepted: u64,
        output: *mut *mut c_void,
    ) -> c_int {
        assert!(accepted > 0);
        // 安全边界：测试输入是 CString，输出槽由 AccessState 创建。
        let assertion = unsafe { CStr::from_ptr(assertion) };
        let status = if assertion.to_bytes() == b"refused" {
            403
        } else {
            200
        };
        // 安全边界：close 恢复并释放此唯一 Box。
        unsafe {
            *output = Box::into_raw(Box::new(Fake { polls: 0, status })).cast();
        }
        0
    }
    unsafe extern "C" fn poll(
        pointer: *mut c_void,
        output: *mut c_char,
        capacity: u32,
        report: *mut Report,
    ) -> c_int {
        // 安全边界：请求和报告指针都属于本测试的固定 ABI。
        let (fake, report) = unsafe { (&mut *pointer.cast::<Fake>(), &mut *report) };
        fake.polls += 1;
        if fake.polls == 1 {
            return 0;
        }
        let response = br#"{"music_token":"fixture-authorized-user"}"#;
        report.done = 1;
        report.length = response.len() as u32;
        report.status = fake.status;
        if capacity > 0 {
            assert_eq!(capacity, report.length);
            // 安全边界：调用方分配了报告长度的字节缓冲。
            unsafe {
                std::ptr::copy_nonoverlapping(response.as_ptr(), output.cast(), response.len());
            }
        }
        0
    }
    unsafe extern "C" fn close(pointer: *mut c_void) -> c_int {
        // 安全边界：句柄先从集合移除，再释放一次。
        unsafe {
            drop(Box::from_raw(pointer.cast::<Fake>()));
        }
        0
    }
    #[tokio::test]
    async fn authorization_poll_preserves_pending_and_rejects_denied_response_without_body() {
        let mut state = AccessState::new(Some(Api { start, poll, close }));
        for (assertion, success) in [("application-fixture", true), ("refused", false)] {
            let (send, receive) = oneshot::channel();
            state.execute(
                Some(std::ptr::dangling_mut()),
                AccessCommand::Start(assertion.into(), 1, send),
            );
            let id = receive.await.unwrap().unwrap();
            let (send, receive) = oneshot::channel();
            state.execute(None, AccessCommand::Poll(id, send));
            assert!(receive.await.unwrap().unwrap().is_none());
            let (send, receive) = oneshot::channel();
            state.execute(None, AccessCommand::Poll(id, send));
            let result = receive.await.unwrap();
            if success {
                assert_eq!(
                    result.unwrap().unwrap(),
                    r#"{"music_token":"fixture-authorized-user"}"#
                );
            } else {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("403"));
                assert!(!error.contains("fixture-authorized-user"));
            }
            state.execute(None, AccessCommand::Close(id, None));
            state.execute(None, AccessCommand::Close(id, None));
            assert!(state.requests.is_empty());
        }
    }
}
