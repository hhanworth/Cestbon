//! 固定歌词 C ABI，句柄只由原生调用线程持有。
use crate::{NativeError, lyrics::LyricsCommand};
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_int, c_void},
};
#[repr(C)]
#[derive(Default)]
struct Report {
    done: u32,
    length: u32,
    status: i32,
}
pub(super) struct Api {
    start: unsafe extern "C" fn(*mut c_void, u64, *mut *mut c_void) -> c_int,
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
                    unsafe extern "C" fn(*mut c_void, u64, *mut *mut c_void) -> c_int,
                >(get(c"cestbon_lyrics_start")?),
                poll: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *mut c_char, u32, *mut Report) -> c_int,
                >(get(c"cestbon_lyrics_poll")?),
                close: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> c_int>(
                    get(c"cestbon_lyrics_close")?,
                ),
            })
        }
    }
}
pub(super) struct LyricsState {
    api: Option<Api>,
    next: u64,
    requests: HashMap<u64, *mut c_void>,
}
fn error(code: i32) -> NativeError {
    NativeError::MediaSource(format!("Apple 歌词请求失败（{code}）"))
}
impl LyricsState {
    pub(super) fn new(api: Option<Api>) -> Self {
        Self {
            api,
            next: 0,
            requests: HashMap::new(),
        }
    }
    pub(super) fn execute(&mut self, account: Option<*mut c_void>, command: LyricsCommand) {
        let Some(api) = &self.api else {
            command.fail(NativeError::MissingSymbol("cestbon_lyrics_start".into()));
            return;
        };
        match command {
            LyricsCommand::Start(song, reply) => {
                if reply.is_closed() {
                    return;
                }
                let result = (|| {
                    let account = account.ok_or(NativeError::AccountUnavailable)?;
                    if self.requests.len() >= 2 {
                        return Err(NativeError::Busy);
                    }
                    let id = self.next.checked_add(1).ok_or(NativeError::Unavailable)?;
                    let mut request = std::ptr::null_mut();
                    // SAFETY: 账号上下文及输出句柄均由当前原生线程独占。
                    let status = unsafe { (api.start)(account, song, &mut request) };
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
                        eprintln!("Apple 歌词请求释放失败（{status}）");
                    }
                }
            }
            LyricsCommand::Poll(id, reply) => {
                if reply.is_closed() {
                    return;
                }
                let result = (|| {
                    let request = *self.requests.get(&id).ok_or(NativeError::Cancelled)?;
                    let mut report = Report::default();
                    // SAFETY: 首次轮询仅返回 POD 状态，不接收歌词字节。
                    let status =
                        unsafe { (api.poll)(request, std::ptr::null_mut(), 0, &mut report) };
                    if status != 0 {
                        return Err(error(status));
                    }
                    if report.done == 0 {
                        return Ok(None);
                    }
                    if report.status != 0 {
                        return Err(error(report.status));
                    }
                    if report.length > 1024 * 1024 {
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
            LyricsCommand::Close(id) => {
                if let Some(request) = self.requests.remove(&id) {
                    // SAFETY: 句柄已经从所有者集合取出，且只释放一次。
                    let status = unsafe { (api.close)(request) };
                    if status != 0 {
                        eprintln!("Apple 歌词请求释放失败（{status}）");
                    }
                }
            }
        }
    }
    pub(super) fn close_all(&mut self) -> Result<(), NativeError> {
        let mut failure = None;
        if let Some(api) = &self.api {
            for (_, request) in self.requests.drain() {
                // SAFETY: 退出账号先取消其全部歌词请求，再释放账号上下文。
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
        text: &'static [u8],
    }
    unsafe extern "C" fn start(_: *mut c_void, _: u64, output: *mut *mut c_void) -> c_int {
        // SAFETY: 测试调用者提供可写的句柄槽，close 恢复同一 Box。
        unsafe {
            *output = Box::into_raw(Box::new(Fake {
                polls: 0,
                text: b"<tt><body><p>fixture</p></body></tt>",
            }))
            .cast();
        }
        0
    }
    unsafe extern "C" fn poll(
        ptr: *mut c_void,
        output: *mut c_char,
        capacity: u32,
        report: *mut Report,
    ) -> c_int {
        // SAFETY: 三个指针均由本测试的固定 ABI 调用提供。
        let (fake, report) = unsafe { (&mut *ptr.cast::<Fake>(), &mut *report) };
        fake.polls += 1;
        if fake.polls == 1 {
            return 0;
        }
        report.done = 1;
        report.length = fake.text.len() as u32;
        if capacity > 0 {
            assert_eq!(capacity, report.length);
            unsafe {
                std::ptr::copy_nonoverlapping(fake.text.as_ptr(), output.cast(), fake.text.len());
            }
        }
        0
    }
    unsafe extern "C" fn close(ptr: *mut c_void) -> c_int {
        // SAFETY: ptr 来自 start，状态表先移除再释放。
        unsafe {
            drop(Box::from_raw(ptr.cast::<Fake>()));
        }
        0
    }
    #[tokio::test]
    async fn pending_lyrics_are_polled_without_blocking_and_closed_by_id() {
        let mut state = LyricsState::new(Some(Api { start, poll, close }));
        let (send, receive) = oneshot::channel();
        state.execute(
            Some(std::ptr::dangling_mut()),
            LyricsCommand::Start(1, send),
        );
        let id = receive.await.unwrap().unwrap();
        let (send, receive) = oneshot::channel();
        state.execute(None, LyricsCommand::Poll(id, send));
        assert!(receive.await.unwrap().unwrap().is_none());
        let (send, receive) = oneshot::channel();
        state.execute(None, LyricsCommand::Poll(id, send));
        assert_eq!(
            receive.await.unwrap().unwrap().unwrap(),
            "<tt><body><p>fixture</p></body></tt>"
        );
        state.execute(None, LyricsCommand::Close(id));
        assert!(state.requests.is_empty());
        let (send, receive) = oneshot::channel();
        state.execute(None, LyricsCommand::Poll(id, send));
        assert_eq!(receive.await.unwrap(), Err(NativeError::Cancelled));
    }
    #[tokio::test]
    async fn cancelled_start_never_allocates_and_account_close_releases_pending_requests() {
        let mut state = LyricsState::new(Some(Api { start, poll, close }));
        let (send, receive) = oneshot::channel();
        drop(receive);
        state.execute(
            Some(std::ptr::dangling_mut()),
            LyricsCommand::Start(1, send),
        );
        assert!(state.requests.is_empty());
        let (send, receive) = oneshot::channel();
        state.execute(
            Some(std::ptr::dangling_mut()),
            LyricsCommand::Start(1, send),
        );
        assert!(receive.await.unwrap().is_ok());
        state.close_all().unwrap();
        assert!(state.requests.is_empty());
    }
}
