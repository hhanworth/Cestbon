//! User interaction for a synchronous native authentication flow. Replies have
//! their own mailbox and never queue behind the native call they unblock.
use crate::NativeError;
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChallengeKind {
    Credentials,
    VerificationCode,
    Dialog,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub id: u64,
    pub kind: ChallengeKind,
    pub title: String,
    pub message: String,
    pub choices: Vec<String>,
}
/// Intentionally has no Debug or serialization implementation.
pub enum ChallengeAnswer {
    Credentials { username: String, password: String },
    VerificationCode(String),
    Choice(usize),
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct AccountState {
    pub has_account: bool,
    pub display_name: String,
}
pub(crate) const CHALLENGE_TIMEOUT: Duration = Duration::from_secs(600);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Login,
    Playback,
    Retry,
    Preload,
    Transfer,
}
struct State {
    username: String,
    password: Vec<u8>,
    submitted: bool,
    purpose: Purpose,
    conflict: Option<NativeError>,
    needs_login: bool,
    cancelled: bool,
    expired: bool,
    pending: Option<Challenge>,
    answer: Option<ChallengeAnswer>,
}
static NEXT_CHALLENGE: AtomicU64 = AtomicU64::new(1);
fn wipe(bytes: &mut [u8]) {
    // SAFETY: these are exclusively borrowed, initialized bytes.
    for byte in bytes {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}
impl State {
    fn clear_secrets(&mut self) {
        wipe(&mut self.password);
        self.password.clear();
        match self.answer.take() {
            Some(ChallengeAnswer::VerificationCode(code)) => wipe(&mut code.into_bytes()),
            Some(ChallengeAnswer::Credentials { password, .. }) => wipe(&mut password.into_bytes()),
            _ => {}
        }
    }
}
impl Drop for State {
    fn drop(&mut self) {
        self.clear_secrets();
    }
}
pub struct AuthInteraction {
    state: Mutex<State>,
    wake: Condvar,
    events: watch::Sender<Option<Challenge>>,
    pub(crate) transfers: watch::Sender<()>,
}

fn validate_credentials(username: &str, password: &str) -> Result<(), NativeError> {
    if username.is_empty()
        || password.is_empty()
        || username.len() >= 512
        || password.len() > 1900
        || username.contains('\0')
        || password.contains('\0')
    {
        return Err(NativeError::InvalidCredentials);
    }
    Ok(())
}

// Only the account-type picker repeats a choice already made by submitting the form.
fn existing_account(title: &str, message: &str, choices: &[String]) -> Option<usize> {
    if !title.trim().eq_ignore_ascii_case("Sign In")
        || !message.trim().is_empty()
        || choices.len() != 3
    {
        return None;
    }
    let index = |label: &str| {
        choices
            .iter()
            .position(|s| s.trim().eq_ignore_ascii_case(label))
    };
    index("Create New Apple ID")?;
    index("Cancel")?;
    index("Use Existing Apple ID")
}

impl AuthInteraction {
    pub fn new(username: String, password: String) -> Result<Arc<Self>, NativeError> {
        let username = username.trim();
        validate_credentials(username, &password)?;
        Ok(Self::with_state(
            username.to_owned(),
            password.into_bytes(),
            Purpose::Login,
        ))
    }
    /// 为已登录会话建立播放确认邮箱，只接受原生对话框选择。
    pub fn for_playback() -> Arc<Self> {
        Self::with_state(String::new(), Vec::new(), Purpose::Playback)
    }
    /// 预取不得等待用户交互，也不能切走其他设备的播放。
    pub fn for_preload() -> Arc<Self> {
        Self::with_state(String::new(), Vec::new(), Purpose::Preload)
    }
    /// 仅在第一次播放冲突时等旧会话释放，再做一次普通申请。
    pub fn retry_playback() -> Arc<Self> {
        Self::with_state(String::new(), Vec::new(), Purpose::Retry)
    }
    /// 只有当前确认过的请求可以生成一次接续尝试。
    pub fn transfer_attempt(&self) -> Result<Arc<Self>, NativeError> {
        let mut state = self.state.lock().map_err(|_| NativeError::Unavailable)?;
        if state.conflict != Some(NativeError::TransferRequested) {
            return Err(NativeError::PlaybackConflict);
        }
        state.conflict = None;
        Ok(Self::with_state(
            String::new(),
            Vec::new(),
            Purpose::Transfer,
        ))
    }
    pub(crate) fn transferring(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|s| s.purpose == Purpose::Transfer)
    }
    fn with_state(username: String, password: Vec<u8>, purpose: Purpose) -> Arc<Self> {
        let (events, _) = watch::channel(None);
        Arc::new(Self {
            state: Mutex::new(State {
                username,
                password,
                purpose,
                conflict: None,
                submitted: false,
                needs_login: false,
                cancelled: false,
                expired: false,
                pending: None,
                answer: None,
            }),
            wake: Condvar::new(),
            events,
            transfers: watch::Sender::new(()),
        })
    }
    pub fn subscribe(&self) -> watch::Receiver<Option<Challenge>> {
        self.events.subscribe()
    }
    pub(crate) fn is_playback(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.purpose != Purpose::Login)
    }
    pub fn cancel(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.cancelled = true;
            state.pending = None;
            state.clear_secrets();
        }
        self.events.send_replace(None);
        self.wake.notify_all();
    }
    pub fn is_cancelled(&self) -> bool {
        self.interruption().is_some()
    }
    pub(crate) fn interruption(&self) -> Option<NativeError> {
        let Ok(state) = self.state.lock() else {
            return Some(NativeError::Unavailable);
        };
        if state.cancelled {
            Some(NativeError::Cancelled)
        } else if let Some(error) = &state.conflict {
            Some(error.clone())
        } else if state.needs_login {
            Some(NativeError::InvalidCredentials)
        } else if state.expired {
            Some(NativeError::ChallengeExpired)
        } else {
            None
        }
    }
    pub fn answer(&self, id: u64, mut answer: ChallengeAnswer) -> Result<(), NativeError> {
        let mut state = self.state.lock().map_err(|_| NativeError::Unavailable)?;
        let pending = state.pending.as_ref().ok_or(NativeError::StaleChallenge)?;
        if state.cancelled || pending.id != id {
            return Err(NativeError::StaleChallenge);
        }
        match (&pending.kind, &mut answer) {
            (ChallengeKind::Credentials, ChallengeAnswer::Credentials { username, password }) => {
                *username = username.trim().to_owned();
                validate_credentials(username, password)?;
            }
            (ChallengeKind::VerificationCode, ChallengeAnswer::VerificationCode(code)) => {
                code.retain(|c| !c.is_whitespace() && c != '-');
                if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(NativeError::InvalidCredentials);
                }
            }
            (ChallengeKind::Dialog, ChallengeAnswer::Choice(index))
                if *index < pending.choices.len() => {}
            _ => return Err(NativeError::InvalidCredentials),
        }
        state.answer = Some(answer);
        state.pending = None;
        self.events.send_replace(None);
        self.wake.notify_one();
        Ok(())
    }
    pub(crate) fn respond(
        &self,
        kind: u32,
        title: String,
        message: String,
        choices: Vec<String>,
        username: &mut [u8],
        password: &mut [u8],
    ) -> Result<i32, NativeError> {
        let mut state = self.state.lock().map_err(|_| NativeError::Unavailable)?;
        if state.cancelled || state.expired {
            return Err(NativeError::Cancelled);
        }
        if state.purpose == Purpose::Preload {
            state.cancelled = true;
            return Err(NativeError::Cancelled);
        }
        if let Some(error) = &state.conflict {
            return Err(error.clone());
        }
        if state.purpose != Purpose::Login && kind != 2 {
            state.needs_login = true;
            return Err(NativeError::InvalidCredentials);
        }
        if kind == 2
            && state.purpose == Purpose::Login
            && !state.submitted
            && let Some(index) = existing_account(&title, &message, &choices)
        {
            return Ok(index as i32);
        }
        if kind == 0 && !state.submitted {
            state.submitted = true;
        } else {
            let kind = match kind {
                0 => {
                    // Retry stays in this native flow, but always requires new user input.
                    state.clear_secrets();
                    ChallengeKind::Credentials
                }
                1 => ChallengeKind::VerificationCode,
                2 => ChallengeKind::Dialog,
                _ => return Err(NativeError::StaleChallenge),
            };
            // 这是本机的接续播放操作，不能把它的选项索引发给 Apple 的订阅升级对话框。
            let conflict = state.purpose != Purpose::Login
                && kind == ChallengeKind::Dialog
                && [title.as_str(), message.as_str()].iter().any(|s| {
                    s.trim()
                        .trim_end_matches('.')
                        .eq_ignore_ascii_case("More than one device is trying to play music")
                });
            if conflict && state.purpose != Purpose::Retry {
                state.conflict = Some(NativeError::PlaybackConflict);
                return Err(NativeError::PlaybackConflict);
            }
            let (title, message, choices) = if conflict {
                ("要在此设备播放吗？".into(), "Apple Music 报告此账户仍有播放会话。继续将在这里重新请求播放，并可能暂停其他设备上的音乐。".into(), vec!["在此设备播放".into()])
            } else {
                (title, message, choices)
            };
            let challenge = Challenge {
                id: NEXT_CHALLENGE.fetch_add(1, Ordering::Relaxed),
                kind,
                title,
                message,
                choices,
            };
            state.pending = Some(challenge.clone());
            self.events.send_replace(Some(challenge));
            let (next, timed) = self
                .wake
                .wait_timeout_while(state, CHALLENGE_TIMEOUT, |s| {
                    s.answer.is_none() && !s.cancelled
                })
                .map_err(|_| NativeError::Unavailable)?;
            state = next;
            if timed.timed_out() || state.cancelled {
                state.expired = timed.timed_out();
                state.pending = None;
                state.clear_secrets();
                self.events.send_replace(None);
                return Err(if state.cancelled {
                    NativeError::Cancelled
                } else {
                    NativeError::ChallengeExpired
                });
            }
            match state.answer.take() {
                Some(ChallengeAnswer::Choice(0)) if conflict => {
                    state.conflict = Some(NativeError::TransferRequested);
                    return Err(NativeError::TransferRequested);
                }
                Some(ChallengeAnswer::Choice(i)) => return Ok(i as i32),
                Some(ChallengeAnswer::Credentials { username, password }) => {
                    state.username = username;
                    state.password = password.into_bytes();
                }
                Some(ChallengeAnswer::VerificationCode(code)) => {
                    let mut code = code.into_bytes();
                    password[state.password.len()..state.password.len() + code.len()]
                        .copy_from_slice(&code);
                    wipe(&mut code);
                }
                None => return Err(NativeError::StaleChallenge),
            }
        }
        username[..state.username.len()].copy_from_slice(state.username.as_bytes());
        password[..state.password.len()].copy_from_slice(&state.password);
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn existing_account_picker_and_retry_use_new_input_in_the_same_flow() {
        let interaction =
            AuthInteraction::new("  a@example.invalid ".into(), " old ".into()).unwrap();
        let mut rx = interaction.subscribe();
        let callback = interaction.clone();
        let task = std::thread::spawn(move || {
            let mut user = [0; 512];
            let mut password = [0; 2048];
            let picker = vec![
                "Cancel".into(),
                "Create New Apple ID".into(),
                "Use Existing Apple ID".into(),
            ];
            assert_eq!(
                callback.respond(
                    2,
                    "Sign In".into(),
                    String::new(),
                    picker,
                    &mut user,
                    &mut password
                ),
                Ok(2)
            );
            callback
                .respond(
                    0,
                    String::new(),
                    String::new(),
                    vec![],
                    &mut user,
                    &mut password,
                )
                .unwrap();
            assert!(user.starts_with(b"a@example.invalid\0"));
            assert!(password.starts_with(b" old \0"));
            let retry = vec!["Cancel".into(), "Retry".into()];
            assert_eq!(
                callback.respond(
                    2,
                    "Check the account information you entered and try again.".into(),
                    String::new(),
                    retry,
                    &mut user,
                    &mut password
                ),
                Ok(1)
            );
            for kind in [0, 1] {
                user.fill(0);
                password.fill(0);
                callback
                    .respond(
                        kind,
                        String::new(),
                        String::new(),
                        vec![],
                        &mut user,
                        &mut password,
                    )
                    .unwrap();
                assert!(user.starts_with(b"b@example.invalid\0"));
                if kind == 0 {
                    assert!(password.starts_with(b"new\0"));
                } else {
                    assert!(password.starts_with(b"new012345\0"));
                }
            }
        });
        for (kind, answer) in [
            (ChallengeKind::Dialog, ChallengeAnswer::Choice(1)),
            (
                ChallengeKind::Credentials,
                ChallengeAnswer::Credentials {
                    username: "b@example.invalid".into(),
                    password: "new".into(),
                },
            ),
            (
                ChallengeKind::VerificationCode,
                ChallengeAnswer::VerificationCode("012 345".into()),
            ),
        ] {
            let challenge =
                tokio::time::timeout(Duration::from_secs(2), rx.wait_for(Option::is_some))
                    .await
                    .unwrap()
                    .unwrap()
                    .clone()
                    .unwrap();
            assert_eq!(challenge.kind, kind);
            if kind == ChallengeKind::Credentials {
                assert!(interaction.state.lock().unwrap().password.is_empty());
                assert_eq!(
                    interaction.answer(
                        challenge.id,
                        ChallengeAnswer::Credentials {
                            username: " ".into(),
                            password: "new".into()
                        }
                    ),
                    Err(NativeError::InvalidCredentials)
                );
            }
            if kind == ChallengeKind::VerificationCode {
                assert_eq!(
                    interaction.answer(
                        challenge.id,
                        ChallengeAnswer::VerificationCode("12x456".into())
                    ),
                    Err(NativeError::InvalidCredentials)
                );
            }
            interaction.answer(challenge.id, answer).unwrap();
        }
        task.join().unwrap();
    }

    #[test]
    fn picker_does_not_accept_an_unrelated_confirmation() {
        let choices = vec![
            "Use Existing Apple ID".into(),
            "Create New Apple ID".into(),
            "Cancel".into(),
        ];
        assert_eq!(
            existing_account("Sign In", "Review new terms", &choices),
            None
        );
        assert_eq!(existing_account("Authorize", "", &choices), None);
        assert_eq!(existing_account("Sign In", "", &choices[..2]), None);
    }
    #[tokio::test]
    async fn second_factor_reply_reaches_blocked_callback_and_stale_reply_is_rejected() {
        let interaction =
            AuthInteraction::new("fixture@example.invalid".into(), "fixture-password".into())
                .unwrap();
        let mut rx = interaction.subscribe();
        let callback = interaction.clone();
        let task = std::thread::spawn(move || {
            let (mut user, mut password) = ([0; 512], [0; 2048]);
            callback
                .respond(
                    0,
                    String::new(),
                    String::new(),
                    vec![],
                    &mut user,
                    &mut password,
                )
                .unwrap();
            assert!(password.starts_with(b"fixture-password\0"));
            password.fill(0);
            callback
                .respond(
                    1,
                    "Verify".into(),
                    "Code".into(),
                    vec![],
                    &mut user,
                    &mut password,
                )
                .unwrap();
            assert!(password.starts_with(b"fixture-password123456\0"));
        });
        rx.changed().await.unwrap();
        let id = rx.borrow_and_update().as_ref().unwrap().id;
        assert!(
            interaction
                .answer(id + 1, ChallengeAnswer::VerificationCode("123456".into()))
                .is_err()
        );
        interaction
            .answer(id, ChallengeAnswer::VerificationCode("123456".into()))
            .unwrap();
        task.join().unwrap();
        assert!(
            interaction
                .answer(id, ChallengeAnswer::VerificationCode("123456".into()))
                .is_err()
        );
    }
    #[test]
    fn playback_credentials_require_login_without_supplying_secrets() {
        for kind in [0, 1] {
            let interaction = AuthInteraction::for_playback();
            let (mut username, mut password) = ([0; 512], [0; 2048]);
            assert_eq!(
                interaction.respond(
                    kind,
                    String::new(),
                    String::new(),
                    vec![],
                    &mut username,
                    &mut password
                ),
                Err(NativeError::InvalidCredentials)
            );
            assert_eq!(
                interaction.interruption(),
                Some(NativeError::InvalidCredentials)
            );
            assert!(username.iter().all(|byte| *byte == 0));
            assert!(password.iter().all(|byte| *byte == 0));
        }
    }

    fn conflict(i: &AuthInteraction) -> Result<i32, NativeError> {
        i.respond(
            2,
            "More than one device is trying to play music.".into(),
            "With a Family plan…".into(),
            vec!["Not Now".into(), "Upgrade".into()],
            &mut [0; 512],
            &mut [0; 2048],
        )
    }
    #[tokio::test]
    async fn stale_playback_conflict_retries_silently_then_requires_explicit_transfer() {
        let preload = AuthInteraction::for_preload();
        assert_eq!(conflict(&preload), Err(NativeError::Cancelled));
        assert!(preload.subscribe().borrow().is_none());
        let initial = AuthInteraction::for_playback();
        assert_eq!(conflict(&initial), Err(NativeError::PlaybackConflict));
        assert!(initial.subscribe().borrow().is_none());
        assert!(initial.transfer_attempt().is_err());
        for accept in [false, true] {
            let retry = AuthInteraction::retry_playback();
            let mut events = retry.subscribe();
            let worker = retry.clone();
            let task = std::thread::spawn(move || conflict(&worker));
            events.changed().await.unwrap();
            let challenge = events.borrow_and_update().clone().unwrap();
            assert_eq!(challenge.choices, ["在此设备播放"]);
            if accept {
                retry
                    .answer(challenge.id, ChallengeAnswer::Choice(0))
                    .unwrap();
                assert_eq!(task.join().unwrap(), Err(NativeError::TransferRequested));
                assert_eq!(retry.interruption(), Some(NativeError::TransferRequested));
                let transfer = retry.transfer_attempt().unwrap();
                assert!(transfer.transferring());
                assert_eq!(conflict(&transfer), Err(NativeError::PlaybackConflict));
                assert!(transfer.subscribe().borrow().is_none());
            } else {
                retry.cancel();
                assert_eq!(task.join().unwrap(), Err(NativeError::Cancelled));
            }
            assert!(retry.transfer_attempt().is_err());
            assert!(events.borrow().is_none());
        }
    }

    #[tokio::test]
    async fn playback_dialog_returns_the_selected_choice() {
        let interaction = AuthInteraction::for_playback();
        let mut events = interaction.subscribe();
        let callback = interaction.clone();
        let task = std::thread::spawn(move || {
            callback.respond(
                2,
                "播放确认".into(),
                String::new(),
                vec!["取消".into(), "继续".into()],
                &mut [0; 512],
                &mut [0; 2048],
            )
        });
        events.changed().await.unwrap();
        let id = events.borrow_and_update().as_ref().unwrap().id;
        interaction.answer(id, ChallengeAnswer::Choice(1)).unwrap();
        assert_eq!(task.join().unwrap(), Ok(1));
        assert!(events.borrow().is_none());
    }

    #[tokio::test]
    async fn cancellation_wakes_dialog_without_selecting_a_button() {
        let interaction =
            AuthInteraction::new("fixture@example.invalid".into(), "fixture-password".into())
                .unwrap();
        let mut rx = interaction.subscribe();
        let callback = interaction.clone();
        let task = std::thread::spawn(move || {
            callback.respond(
                2,
                "Sign in".into(),
                String::new(),
                vec!["Accept".into()],
                &mut [0; 512],
                &mut [0; 2048],
            )
        });
        rx.changed().await.unwrap();
        interaction.cancel();
        assert_eq!(task.join().unwrap(), Err(NativeError::Cancelled));
    }
}
