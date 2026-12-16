//! 当前会话的固定媒体 ABI，所有原生对象由调用线程独占。
use crate::{
    NativeError,
    auth::AuthInteraction,
    media::{MediaCommand, OpenedMedia, PcmBlock},
};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
    sync::atomic::Ordering,
};

#[repr(C)]
struct MediaInfo {
    url: [c_char; 8192],
    service_status: i32,
    ready: u32,
}
#[repr(C)]
struct Format {
    rate: u32,
    channels: u32,
    codec: u32,
    bits_per_sample: u32,
    frames_per_packet: u32,
    config: *const u8,
    length: u32,
}
#[repr(C)]
struct Sample {
    bytes: *const u8,
    length: u32,
    time_us: u64,
    duration_us: u64,
    protected: u32,
}
#[repr(C)]
#[derive(Default)]
struct Report {
    samples: u32,
    ended: u32,
    status: i32,
    time_us: u64,
}
type Start = unsafe extern "C" fn(
    *mut c_void,
    u64,
    crate::ffi_account::Callback,
    *mut c_void,
    *mut *mut c_void,
) -> c_int;
pub(crate) struct Api {
    start: Start,
    transfer: Option<Start>,
    poll: unsafe extern "C" fn(*mut c_void, *mut MediaInfo) -> c_int,
    configure: unsafe extern "C" fn(*mut c_void, *const Format, *const c_char) -> c_int,
    push: unsafe extern "C" fn(*mut c_void, *const Sample, u32, u32) -> c_int,
    read: unsafe extern "C" fn(*mut c_void, *mut f32, u32, *mut Report) -> c_int,
    close: unsafe extern "C" fn(*mut c_void) -> c_int,
}
impl Api {
    pub(crate) unsafe fn resolve(
        mut get: impl FnMut(&CStr) -> Option<*mut c_void>,
    ) -> Option<Self> {
        // 安全边界：每个导出签名来自同批次 shim/api.h，DSO 保持至进程退出。
        Some(unsafe {
            Self {
                start: std::mem::transmute::<*mut c_void, Start>(get(c"cestbon_media_start")?),
                transfer: get(c"cestbon_media_transfer")
                    .map(|p| std::mem::transmute::<*mut c_void, Start>(p)),
                poll: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *mut MediaInfo) -> c_int,
                >(get(c"cestbon_media_poll")?),
                configure: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *const Format, *const c_char) -> c_int,
                >(get(c"cestbon_media_configure")?),
                push: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *const Sample, u32, u32) -> c_int,
                >(get(c"cestbon_media_push")?),
                read: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *mut f32, u32, *mut Report) -> c_int,
                >(get(c"cestbon_media_read")?),
                close: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void) -> c_int>(
                    get(c"cestbon_media_close")?,
                ),
            }
        })
    }
}
#[derive(Default)]
pub(crate) struct MediaState {
    pub(crate) api: Option<Api>,
    sessions: BTreeMap<u64, (*mut c_void, std::sync::Arc<AuthInteraction>)>,
    serial: u64,
}
fn check(status: i32, stage: &'static str) -> Result<(), NativeError> {
    if status == 0 {
        Ok(())
    } else {
        Err(NativeError::Media {
            stage,
            code: status,
        })
    }
}
impl MediaState {
    pub(crate) fn new(api: Option<Api>) -> Self {
        Self {
            api,
            ..Default::default()
        }
    }
    pub(crate) fn close_all(&mut self) -> Result<(), NativeError> {
        let mut result = Ok(());
        if let Some(api) = &self.api {
            for (_, (ptr, _interaction)) in std::mem::take(&mut self.sessions) {
                // 安全边界：句柄只由本线程从匹配的 open 获得并释放一次。
                if let Err(error) = check(unsafe { (api.close)(ptr) }, "释放播放会话") {
                    result = Err(error);
                }
            }
        }
        result
    }
    fn open_session(
        &mut self,
        account: Option<*mut c_void>,
        song: u64,
        interaction: &std::sync::Arc<AuthInteraction>,
    ) -> Result<u64, NativeError> {
        let account = account.ok_or(NativeError::AccountUnavailable)?;
        let api = self.api.as_ref().ok_or(NativeError::AccountUnavailable)?;
        let mut closing = Ok(());
        for (_, (ptr, _interaction)) in self
            .sessions
            .extract_if(.., |_, (_, previous)| previous.is_cancelled())
        {
            // 安全边界：所有者线程移除并释放旧句柄，交互邮箱保持至释放返回。晚到的 Close 按 ID 无操作。
            if let Err(error) = check(unsafe { (api.close)(ptr) }, "释放播放会话") {
                closing = Err(error);
            }
        }
        closing?;
        if self.sessions.len() >= 2 {
            return Err(NativeError::Busy);
        }
        if let Some(error) = interaction.interruption() {
            return Err(error);
        }
        let mut ptr = std::ptr::null_mut();
        let start = if interaction.transferring() {
            api.transfer.ok_or_else(|| {
                NativeError::MediaSource("请更新 Apple Music 运行组件以接续播放。".into())
            })?
        } else {
            api.start
        };
        let transfer = crate::network::begin(interaction)?;
        // 安全边界：输出缓冲及账户句柄存活至同步调用结束。
        let status = unsafe {
            start(
                account,
                song,
                crate::ffi_account::callback,
                std::sync::Arc::as_ptr(interaction).cast_mut().cast(),
                &mut ptr,
            )
        };
        drop(transfer);
        if let Some(error) = interaction.interruption() {
            if !ptr.is_null() {
                // 安全边界：取消期间刚创建的句柄尚未存入会话集合，只在这里释放。
                check(unsafe { (api.close)(ptr) }, "释放播放会话")?;
            }
            return Err(error);
        }
        check(status, "开始曲目资产请求")?;
        if ptr.is_null() {
            return Err(NativeError::Media {
                stage: "申请曲目资产",
                code: -1,
            });
        }
        self.serial += 1;
        let id = self.serial;
        self.sessions.insert(id, (ptr, interaction.clone()));
        Ok(id)
    }
    pub(crate) fn execute(&mut self, account: Option<*mut c_void>, request: MediaCommand) {
        let Some(api) = &self.api else {
            request.fail(NativeError::AccountUnavailable);
            return;
        };
        match request {
            MediaCommand::Open { song, lease, reply } => {
                if reply.is_closed() {
                    return;
                }
                let close = api.close;
                let result = (|| {
                    // 重试在同一个所有者命令中先关后开，保留正在播放的另一首和本次交互。
                    let previous = lease.id.swap(0, Ordering::AcqRel);
                    if previous != 0 {
                        let (ptr, _interaction) = self
                            .sessions
                            .remove(&previous)
                            .ok_or(NativeError::Cancelled)?;
                        // 安全边界：旧句柄已从会话表移除，晚到的响应不再被轮询。
                        check(unsafe { close(ptr) }, "释放播放会话")?;
                    }
                    let id = self.open_session(account, song, &lease.interaction)?;
                    lease.id.store(id, Ordering::Release);
                    Ok(())
                })();
                let _ = reply.send(result);
            }
            MediaCommand::Poll { id, reply } => {
                let result = (|| {
                    let (ptr, interaction) =
                        self.sessions.get(&id).ok_or(NativeError::Cancelled)?;
                    if let Some(error) = interaction.interruption() {
                        return Err(error);
                    }
                    let mut info = MediaInfo {
                        url: [0; 8192],
                        service_status: 0,
                        ready: 0,
                    };
                    let _transfer = crate::network::begin(interaction)?;
                    // 安全边界：轮询只读取已完成的原生响应，账号交互继续使用本请求邮箱。
                    let status = unsafe { (api.poll)(*ptr, &mut info) };
                    if let Some(error) = interaction.interruption() {
                        return Err(error);
                    }
                    check(
                        if info.service_status != 0 {
                            info.service_status
                        } else {
                            status
                        },
                        "申请曲目资产",
                    )?;
                    if info.ready == 0 {
                        return Ok(None);
                    }
                    // 安全边界：shim 为成功响应写入 NUL 结尾的 URL。
                    let url = unsafe { CStr::from_ptr(info.url.as_ptr()) }
                        .to_string_lossy()
                        .into_owned();
                    Ok(Some(OpenedMedia { url }))
                })();
                let _ = reply.send(result);
            }
            MediaCommand::Configure {
                id,
                format,
                content_id,
                reply,
            } => {
                let result = (|| {
                    let (ptr, interaction) =
                        self.sessions.get(&id).ok_or(NativeError::Cancelled)?;
                    let ptr = *ptr;
                    let _transfer = crate::network::begin(interaction)?;
                    let content = CString::new(content_id).map_err(|_| NativeError::Media {
                        stage: "内容标识",
                        code: -1,
                    })?;
                    let native_format = Format {
                        rate: format.rate,
                        channels: u32::from(format.channels),
                        codec: format.codec,
                        bits_per_sample: format.bits_per_sample,
                        frames_per_packet: format.frames_per_packet,
                        config: format.config.as_ptr(),
                        length: format.config.len() as u32,
                    };
                    // 安全边界：配置及内容标识归 Rust 所有，调用返回后不再借用。
                    let status = unsafe { (api.configure)(ptr, &native_format, content.as_ptr()) };
                    if let Some(error) = interaction.interruption() {
                        return Err(error);
                    }
                    check(status, "建立 FairPlay 渲染会话")
                })();
                let _ = reply.send(result);
            }
            MediaCommand::Push {
                id,
                samples,
                end,
                reply,
            } => {
                let result = (|| {
                    let (ptr, _) = self.sessions.get(&id).ok_or(NativeError::Cancelled)?;
                    let ptr = *ptr;
                    let native: Vec<_> = samples
                        .iter()
                        .map(|s| Sample {
                            bytes: s.bytes.as_ptr(),
                            length: s.bytes.len() as u32,
                            time_us: s.time_us,
                            duration_us: s.duration_us,
                            protected: u32::from(s.protected),
                        })
                        .collect();
                    // 安全边界：渲染器在调用中复制样本，Rust 缓冲存活至返回。
                    check(
                        unsafe {
                            (api.push)(ptr, native.as_ptr(), native.len() as u32, u32::from(end))
                        },
                        "提交音频样本",
                    )
                })();
                let _ = reply.send(result);
            }
            MediaCommand::Read { id, reply } => {
                let result = (|| {
                    let (ptr, _) = self.sessions.get(&id).ok_or(NativeError::Cancelled)?;
                    let ptr = *ptr;
                    let mut samples = vec![0f32; 32768];
                    let mut report = Report::default();
                    // 安全边界：固定 ABI 按容量写入完整的交错 f32 样本。
                    check(
                        unsafe {
                            (api.read)(ptr, samples.as_mut_ptr(), samples.len() as u32, &mut report)
                        },
                        "读取渲染输出",
                    )?;
                    if report.samples as usize > samples.len() {
                        return Err(NativeError::Media {
                            stage: "输出长度",
                            code: -1,
                        });
                    }
                    samples.truncate(report.samples as usize);
                    Ok(PcmBlock {
                        samples,
                        ended: report.ended != 0,
                        time_us: report.time_us,
                    })
                })();
                let _ = reply.send(result);
            }
            MediaCommand::Close { id } => {
                if let Some((ptr, _interaction)) = self.sessions.remove(&id) {
                    // 安全边界：此对象所有早先调用已经完成。
                    let result = unsafe { (api.close)(ptr) };
                    if result != 0 {
                        eprintln!("原生播放会话释放失败（{result}）");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Backend, NativeRuntime, RuntimeConfig};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    type Events = Arc<Mutex<Vec<(&'static str, u64)>>>;
    #[derive(Clone)]
    struct Fixture {
        owner: std::thread::ThreadId,
        events: Events,
    }
    struct Session {
        fixture: Fixture,
        song: u64,
        polls: u32,
    }
    unsafe extern "C" fn start(
        account: *mut c_void,
        song: u64,
        _: crate::ffi_account::Callback,
        _: *mut c_void,
        output: *mut *mut c_void,
    ) -> c_int {
        // 安全边界：测试为 account 提供 Fixture，输出槽由 open_session 创建。
        let fixture = unsafe { &*account.cast::<Fixture>() };
        assert_eq!(fixture.owner, std::thread::current().id());
        fixture.events.lock().unwrap().push(("打开", song));
        let session = Box::new(Session {
            fixture: fixture.clone(),
            song,
            polls: 0,
        });
        // 安全边界：固定测试 URL 小于 MediaInfo 容量，句柄由 close 收回。
        unsafe {
            *output = Box::into_raw(session).cast();
        }
        0
    }
    unsafe extern "C" fn poll(pointer: *mut c_void, info: *mut MediaInfo) -> c_int {
        // 安全边界：测试句柄在所有者线程内唯一访问。
        let session = unsafe { &mut *pointer.cast::<Session>() };
        assert_eq!(session.fixture.owner, std::thread::current().id());
        session.polls += 1;
        if session.polls == 1 {
            return 0;
        }
        let url = c"https://example.invalid/fixture.m3u8".to_bytes_with_nul();
        // 安全边界：测试缓冲来自 MediaState 的固定结构。
        unsafe {
            std::ptr::copy_nonoverlapping(url.as_ptr().cast(), (*info).url.as_mut_ptr(), url.len());
            (*info).ready = 1;
        }
        0
    }
    unsafe extern "C" fn configure(_: *mut c_void, _: *const Format, _: *const c_char) -> c_int {
        0
    }
    unsafe extern "C" fn push(_: *mut c_void, _: *const Sample, _: u32, _: u32) -> c_int {
        0
    }
    unsafe extern "C" fn read(
        _: *mut c_void,
        output: *mut f32,
        capacity: u32,
        report: *mut Report,
    ) -> c_int {
        let samples = [
            -1.0,
            -1.0 / 8_388_608.0,
            1.0 / 8_388_608.0,
            8_388_607.0 / 8_388_608.0,
        ];
        assert!(capacity >= samples.len() as u32);
        // 安全边界：MediaState 为测试提供足够的 f32 缓冲和有效报告指针。
        unsafe {
            std::ptr::copy_nonoverlapping(samples.as_ptr(), output, samples.len());
            *report = Report {
                samples: samples.len() as u32,
                ended: 1,
                status: 0,
                time_us: 100_000,
            };
        }
        0
    }
    unsafe extern "C" fn close(pointer: *mut c_void) -> c_int {
        // 安全边界：每个指针由本测试 open 的 Box 创建，只能从会话表取出一次。
        let session = unsafe { Box::from_raw(pointer.cast::<Session>()) };
        assert_eq!(session.fixture.owner, std::thread::current().id());
        session
            .fixture
            .events
            .lock()
            .unwrap()
            .push(("关闭", session.song));
        0
    }
    fn fixture() -> (MediaState, Fixture) {
        (
            MediaState::new(Some(Api {
                start,
                transfer: None,
                poll,
                configure,
                push,
                read,
                close,
            })),
            Fixture {
                owner: std::thread::current().id(),
                events: Arc::default(),
            },
        )
    }

    struct PlaybackFixture {
        media: MediaState,
        account: Fixture,
    }
    impl Backend for PlaybackFixture {
        fn probe(&mut self) -> Result<crate::AbiProbe, NativeError> {
            Err(NativeError::ProbeFailed)
        }
        fn media(&mut self, command: MediaCommand) {
            self.media
                .execute(Some(std::ptr::from_mut(&mut self.account).cast()), command);
        }
        fn close_account(&mut self) -> Result<(), NativeError> {
            self.media.close_all()
        }
    }
    async fn playback_fixture(
        poll: unsafe extern "C" fn(*mut c_void, *mut MediaInfo) -> c_int,
    ) -> (NativeRuntime, Events) {
        let events = Events::default();
        let capture = events.clone();
        let runtime = NativeRuntime::spawn(
            Box::new(move |_| {
                let (mut media, mut account) = fixture();
                account.events = capture;
                media.api.as_mut().unwrap().poll = poll;
                Ok(Box::new(PlaybackFixture { media, account }))
            }),
            Duration::from_secs(2),
        )
        .unwrap();
        runtime
            .initialize(RuntimeConfig::from_directories(
                "/native".into(),
                "/runtime".into(),
            ))
            .await
            .unwrap();
        (runtime, events)
    }

    #[tokio::test]
    async fn stalled_preload_replaces_only_its_own_handle_and_keeps_the_interaction() {
        let (runtime, events) = playback_fixture(poll).await;
        let wait = Duration::from_millis(1);
        let (playing, _) = runtime
            .request_asset(1, AuthInteraction::for_playback(), [wait; 2])
            .await
            .unwrap();
        // 桩在第二次轮询才就绪；首轮只轮询一次，模拟预加载时回调丢失。
        let interaction = AuthInteraction::for_playback();
        let (next, opened) = runtime
            .request_asset(2, interaction.clone(), [Duration::ZERO, wait])
            .await
            .unwrap();
        assert_eq!(opened.url, "https://example.invalid/fixture.m3u8");
        assert!(!interaction.is_cancelled() && !playing.interaction.is_cancelled());
        assert_eq!(next.id.load(Ordering::Acquire), 3);
        assert_eq!(
            *events.lock().unwrap(),
            [("打开", 1), ("打开", 2), ("关闭", 2), ("打开", 2)]
        );
        runtime.close_account().await.unwrap();
        assert_eq!(&events.lock().unwrap()[4..], &[("关闭", 1), ("关闭", 2)]);
    }

    #[tokio::test]
    async fn two_failed_tracks_release_their_leases_and_the_previous_song_can_reopen() {
        let (runtime, events) = playback_fixture(poll).await;
        let wait = [Duration::from_millis(2); 2];
        let (first, _) = runtime
            .request_asset(1, AuthInteraction::for_playback(), wait)
            .await
            .unwrap();
        drop(first);
        for song in [2, 3] {
            let result = runtime
                .request_asset(song, AuthInteraction::for_playback(), [Duration::ZERO; 2])
                .await;
            assert!(matches!(result, Err(NativeError::AssetTimeout)));
        }
        let (again, _) = runtime
            .request_asset(1, AuthInteraction::for_playback(), wait)
            .await
            .unwrap();
        drop(again);
        runtime.close_account().await.unwrap();
        let events = events.lock().unwrap();
        let expected = [1, 2, 2, 3, 3, 1].map(|id| [("打开", id), ("关闭", id)]);
        assert_eq!(events.as_slice(), expected.as_flattened());
    }

    #[tokio::test]
    async fn stalled_asset_retries_once_and_leaves_runtime_usable() {
        let (runtime, events) = playback_fixture(poll).await;
        let result = runtime
            .request_asset(1, AuthInteraction::for_playback(), [Duration::ZERO; 2])
            .await;
        assert!(matches!(result, Err(NativeError::AssetTimeout)));
        let (_next, _) = runtime
            .request_asset(
                2,
                AuthInteraction::for_playback(),
                [Duration::from_millis(1); 2],
            )
            .await
            .unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            [
                ("打开", 1),
                ("关闭", 1),
                ("打开", 1),
                ("关闭", 1),
                ("打开", 2)
            ]
        );
        runtime.close_account().await.unwrap();
    }

    #[tokio::test]
    async fn service_refusal_and_cancellation_do_not_retry_assets() {
        unsafe extern "C" fn denied(_: *mut c_void, _: *mut MediaInfo) -> c_int {
            403
        }
        let (runtime, events) = playback_fixture(denied).await;
        let result = runtime
            .request_asset(1, AuthInteraction::for_playback(), [Duration::ZERO; 2])
            .await;
        assert!(matches!(result, Err(NativeError::Media { code: 403, .. })));
        let cancelled = AuthInteraction::for_playback();
        cancelled.cancel();
        let result = runtime
            .request_asset(2, cancelled, [Duration::ZERO; 2])
            .await;
        assert!(matches!(result, Err(NativeError::Cancelled)));
        runtime.close_account().await.unwrap();
        assert_eq!(*events.lock().unwrap(), [("打开", 1), ("关闭", 1)]);
    }

    #[test]
    fn cancelled_preparation_is_closed_before_immediate_open_and_late_close_is_idempotent() {
        let (mut state, mut fixture) = fixture();
        let account = Some(std::ptr::from_mut(&mut fixture).cast());
        let playing = AuthInteraction::for_playback();
        let old_preparation = AuthInteraction::for_playback();
        let playing_id = state.open_session(account, 1, &playing).unwrap();
        let old_id = state.open_session(account, 2, &old_preparation).unwrap();

        // 新定位已取消上一准备任务，但该任务的 Close 仍待后台排队。
        old_preparation.cancel();
        let current_preparation = AuthInteraction::for_playback();
        let current_id = state
            .open_session(account, 3, &current_preparation)
            .unwrap();
        assert_eq!(
            state.sessions.keys().copied().collect::<Vec<_>>(),
            [playing_id, current_id]
        );
        assert_eq!(
            *fixture.events.lock().unwrap(),
            [("打开", 1), ("打开", 2), ("关闭", 2), ("打开", 3)]
        );

        state.execute(account, MediaCommand::Close { id: old_id });
        assert_eq!(fixture.events.lock().unwrap().len(), 4);
        assert!(state.sessions.contains_key(&current_id));
        state.close_all().unwrap();
        assert_eq!(
            *fixture.events.lock().unwrap(),
            [
                ("打开", 1),
                ("打开", 2),
                ("关闭", 2),
                ("打开", 3),
                ("关闭", 1),
                ("关闭", 3)
            ]
        );
    }

    #[test]
    fn pcm_ffi_preserves_24_bit_low_bits_and_timestamp() {
        let (mut state, mut fixture) = fixture();
        let account = Some(std::ptr::from_mut(&mut fixture).cast());
        let interaction = AuthInteraction::for_playback();
        let id = state.open_session(account, 1, &interaction).unwrap();
        let (reply, mut receive) = tokio::sync::oneshot::channel();
        state.execute(account, MediaCommand::Read { id, reply });
        let pcm = receive.try_recv().unwrap().unwrap();
        let integers: Vec<_> = pcm
            .samples
            .iter()
            .map(|value| (value * 8_388_608.0) as i32)
            .collect();
        assert_eq!(integers, [-8_388_608, -1, 1, 8_388_607]);
        assert_eq!(pcm.time_us, 100_000);
        assert!(pcm.ended);
        state.close_all().unwrap();
    }

    #[test]
    fn two_active_sessions_still_reject_a_third_open() {
        let (mut state, mut fixture) = fixture();
        let account = Some(std::ptr::from_mut(&mut fixture).cast());
        let playing = AuthInteraction::for_playback();
        let prepared = AuthInteraction::for_playback();
        state.open_session(account, 1, &playing).unwrap();
        state.open_session(account, 2, &prepared).unwrap();
        let third = AuthInteraction::for_playback();
        assert!(matches!(
            state.open_session(account, 3, &third),
            Err(NativeError::Busy)
        ));
        assert_eq!(*fixture.events.lock().unwrap(), [("打开", 1), ("打开", 2)]);
        assert_eq!(state.sessions.len(), 2);
        state.close_all().unwrap();
    }
    #[test]
    fn pending_asset_poll_leaves_current_output_commands_available() {
        let (mut state, mut fixture) = fixture();
        let account = Some(std::ptr::from_mut(&mut fixture).cast());
        let playing = AuthInteraction::for_playback();
        let current_id = state.open_session(account, 1, &playing).unwrap();
        let preparation = AuthInteraction::for_playback();
        let pending_id = state.open_session(account, 2, &preparation).unwrap();
        let (send, mut receive) = tokio::sync::oneshot::channel();
        state.execute(
            account,
            MediaCommand::Poll {
                id: pending_id,
                reply: send,
            },
        );
        assert!(receive.try_recv().unwrap().unwrap().is_none());
        let (send, mut receive) = tokio::sync::oneshot::channel();
        state.execute(
            account,
            MediaCommand::Read {
                id: current_id,
                reply: send,
            },
        );
        assert!(receive.try_recv().unwrap().is_ok());
        let (send, mut receive) = tokio::sync::oneshot::channel();
        state.execute(
            account,
            MediaCommand::Poll {
                id: pending_id,
                reply: send,
            },
        );
        assert!(receive.try_recv().unwrap().unwrap().is_some());
        state.close_all().unwrap();
    }
}
