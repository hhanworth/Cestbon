//! Fixed account ABI. All pointers remain on the owner thread; callback input
//! is copied before returning to Apple and credentials are never formatted.
use super::NativeError;
use crate::auth::{AccountState, AuthInteraction};
use std::ffi::{CStr, c_char, c_int, c_void};

#[repr(C)]
#[derive(Default)]
pub(super) struct Report {
    pub status: i32,
    pub has_account: u32,
}
#[repr(C)]
pub(super) struct AuthenticationReport {
    pub account: Report,
    pub service_status: i32,
    pub customer_message: [u8; 256],
}
impl Default for AuthenticationReport {
    fn default() -> Self {
        Self {
            account: Report::default(),
            service_status: 0,
            customer_message: [0; 256],
        }
    }
}
#[repr(C)]
pub(super) struct Challenge {
    kind: u32,
    title: *const c_char,
    message: *const c_char,
    choices: *const *const c_char,
    choice_count: u32,
}
#[repr(C)]
pub(super) struct Answer {
    choice: i32,
    username: [u8; 512],
    password: [u8; 2048],
}
pub(super) type Callback =
    unsafe extern "C" fn(*mut c_void, *const Challenge, *mut Answer) -> c_int;
pub(super) type Open = unsafe extern "C" fn(*const c_char, *mut *mut c_void, *mut Report) -> c_int;
pub(super) type Status = unsafe extern "C" fn(*mut c_void, *mut Report) -> c_int;
#[repr(C)]
pub(super) struct AccountName {
    given: [u8; 256],
    family: [u8; 256],
}
pub(super) type Name = unsafe extern "C" fn(*mut c_void, *mut AccountName) -> c_int;
pub(super) type Preflight = unsafe extern "C" fn() -> c_int;
pub(super) type PrepareDevice = unsafe extern "C" fn(*const c_char, *mut i32) -> c_int;
pub(super) type Authenticate =
    unsafe extern "C" fn(*mut c_void, Callback, *mut c_void, *mut AuthenticationReport) -> c_int;
pub(super) type Close = unsafe extern "C" fn(*mut c_void) -> c_int;
#[repr(C)]
pub(super) struct AssetReport {
    pub service_status: i32,
    pub has_asset: u32,
    pub protection_protocol: [u8; 48],
}
impl Default for AssetReport {
    fn default() -> Self {
        Self {
            service_status: 0,
            has_asset: 0,
            protection_protocol: [0; 48],
        }
    }
}
pub(super) type ProbeAsset = unsafe extern "C" fn(*mut c_void, u64, *mut AssetReport) -> c_int;
pub(super) struct Api {
    pub open: Open,
    pub status: Status,
    pub name: Option<Name>,
    pub preflight: Preflight,
    pub prepare_device: PrepareDevice,
    pub authenticate: Authenticate,
    pub close: Close,
    pub probe_asset: Option<ProbeAsset>,
}

impl AccountName {
    fn display_name(&self) -> String {
        fn part(bytes: &[u8]) -> &str {
            CStr::from_bytes_until_nul(bytes)
                .ok()
                .and_then(|s| s.to_str().ok())
                .unwrap_or_default()
                .trim()
        }
        let given = part(&self.given);
        let family = part(&self.family);
        let han = |ch| matches!(ch, '\u{3400}'..='\u{9fff}');
        match (given, family) {
            ("", name) | (name, "") => name.to_owned(),
            _ if given.starts_with(han) && family.starts_with(han) => format!("{family}{given}"),
            _ => format!("{given} {family}"),
        }
    }
}

impl Api {
    pub(super) fn state(&self, ptr: *mut c_void, report: Report) -> AccountState {
        let has_account = report.has_account != 0;
        let mut name = AccountName {
            given: [0; 256],
            family: [0; 256],
        };
        let mut display_name = String::new();
        if has_account && let Some(read) = self.name {
            // SAFETY: called on the owner thread while the account context is open.
            if unsafe { read(ptr, &mut name) } == 0 {
                display_name = name.display_name();
            }
        }
        AccountState {
            has_account,
            display_name,
        }
    }
}

unsafe fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: the fixed shim owns this NUL-terminated string for the callback.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}
pub(super) unsafe extern "C" fn callback(
    user: *mut c_void,
    question: *const Challenge,
    output: *mut Answer,
) -> c_int {
    if user.is_null() || question.is_null() || output.is_null() {
        return 1;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: pointers are borrowed from authenticate and live through this
        // callback; it never stores them. Output is uniquely owned by the shim.
        let (interaction, question, answer) =
            unsafe { (&*user.cast::<AuthInteraction>(), &*question, &mut *output) };
        if question.choice_count > 32 {
            return Err(NativeError::StaleChallenge);
        }
        let mut choices = Vec::new();
        if question.choice_count > 0 {
            if question.choices.is_null() {
                return Err(NativeError::StaleChallenge);
            }
            // SAFETY: the shim supplied choice_count pointers for this callback.
            for ptr in unsafe {
                std::slice::from_raw_parts(question.choices, question.choice_count as usize)
            } {
                choices.push(unsafe { text(*ptr) });
            }
        }
        answer.username.fill(0);
        answer.password.fill(0);
        answer.choice = interaction.respond(
            question.kind,
            unsafe { text(question.title) },
            unsafe { text(question.message) },
            choices,
            &mut answer.username,
            &mut answer.password,
        )?;
        Ok::<(), NativeError>(())
    }));
    if matches!(result, Ok(Ok(()))) { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::AccountName;
    #[test]
    fn profile_name_uses_only_available_name_fields() {
        for (given, family, expected) in [
            ("Jia", "Lin", "Jia Lin"),
            ("晓明", "林", "林晓明"),
            ("", " 全名 ", "全名"),
            ("", "", ""),
        ] {
            let mut profile = AccountName {
                given: [0; 256],
                family: [0; 256],
            };
            profile.given[..given.len()].copy_from_slice(given.as_bytes());
            profile.family[..family.len()].copy_from_slice(family.as_bytes());
            assert_eq!(profile.display_name(), expected);
        }
    }
}
