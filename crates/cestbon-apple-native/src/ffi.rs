//! The only unsafe boundary. Functions and layouts match the fixed C headers.
//! A library may create TLS/callbacks even before an initialization error. Every
//! successfully dlopened host DSO is therefore retained for process lifetime.
use super::{AbiProbe, AssetProbe, Backend, NativeError, RuntimeConfig};
use crate::{
    auth::{AccountState, AuthInteraction},
    ffi_account,
};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    fs::File,
    io::Read,
    marker::PhantomData,
    path::Path,
    rc::Rc,
};
use std::{path::PathBuf, sync::Arc};

type Initialize = unsafe extern "C" fn(
    c_int,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_char,
    usize,
) -> c_int;
type Open = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;
type Symbol = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type Error = unsafe extern "C" fn() -> *const c_char;
type Probe = unsafe extern "C" fn(*mut ProbeReport) -> c_int;
type PublishRoots = unsafe extern "C" fn(*const c_char, *const c_char, *mut c_char, usize) -> c_int;

#[repr(C)]
#[derive(Default)]
struct ProbeReport {
    version: u32,
    process_id: u32,
    string_roundtrip: u32,
    http_header_roundtrip: u32,
    exception_contained: u32,
}
struct Loaded {
    probe: Probe,
    account_api: Option<ffi_account::Api>,
    account: Option<(*mut c_void, PathBuf)>,
    network_ready: bool,
    media: crate::ffi_media::MediaState,
    lyrics: crate::ffi_lyrics::LyricsState,
    library_access: crate::ffi_library_access::AccessState,
    // Function pointers refer to a thread-owned runtime, not a Send/Sync service.
    _owner: PhantomData<Rc<()>>,
}
impl Backend for Loaded {
    fn library_access(&mut self, command: crate::library_access::AccessCommand) {
        self.library_access
            .execute(self.account.as_ref().map(|(ptr, _)| *ptr), command);
    }
    fn lyrics(&mut self, command: crate::lyrics::LyricsCommand) {
        self.lyrics
            .execute(self.account.as_ref().map(|(ptr, _)| *ptr), command);
    }
    fn media(&mut self, command: crate::media::MediaCommand) {
        self.media
            .execute(self.account.as_ref().map(|(ptr, _)| *ptr), command);
    }
    fn can_authenticate(&self) -> bool {
        self.account_api.is_some() && self.network_ready
    }

    fn probe(&mut self) -> Result<AbiProbe, NativeError> {
        let mut report = ProbeReport::default();
        // SAFETY: resolved from the fixed shim ABI, with caller-owned output and
        // process-lifetime code. Backend is created and used only by its owner.
        let status = unsafe { (self.probe)(&mut report) };
        if status != 0
            || report.version != 1
            || report.process_id != std::process::id()
            || report.string_roundtrip != 1
            || report.http_header_roundtrip != 1
            || report.exception_contained != 1
        {
            return Err(NativeError::ProbeFailed);
        }
        Ok(AbiProbe {
            process_id: report.process_id,
            string_roundtrip: true,
            http_header_roundtrip: true,
            exception_contained: true,
        })
    }
    fn open_account(&mut self, directory: &Path) -> Result<AccountState, NativeError> {
        let name = path_string(directory)?;
        if self.account.as_ref().is_some_and(|(_, p)| p != directory) {
            self.close_account()?;
        }
        let api = self
            .account_api
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?;
        let mut report = ffi_account::Report::default();
        let ptr = if let Some((ptr, _)) = &self.account {
            // SAFETY: account is owned by this thread and uses the matched ABI.
            if unsafe { (api.status)(*ptr, &mut report) } != 0 {
                return Err(NativeError::Authentication(report.status));
            }
            *ptr
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(directory)
                    .and_then(|_| {
                        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
                    })
                    .map_err(|e| NativeError::Load {
                        path: directory.to_owned(),
                        reason: e.to_string(),
                    })?;
            }
            let mut ptr = std::ptr::null_mut();
            // SAFETY: owned path and POD output live through this fixed ABI call.
            let result = unsafe { (api.open)(name.as_ptr(), &mut ptr, &mut report) };
            if result != 0 || ptr.is_null() {
                return Err(NativeError::Authentication(report.status));
            }
            self.account = Some((ptr, directory.to_owned()));
            ptr
        };
        Ok(api.state(ptr, report))
    }
    fn check_account(&self) -> Result<(), NativeError> {
        if !self.network_ready {
            return Err(NativeError::AccountUnavailable);
        }
        let api = self
            .account_api
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?;
        // SAFETY: 固定 shim 在专属线程读取原生设备状态。
        match unsafe { (api.preflight)() } {
            1 => Ok(()),
            0 => Err(NativeError::DeviceUnconfigured),
            _ => Err(NativeError::AccountUnavailable),
        }
    }
    fn prepare_account(&mut self, path: &Path) -> Result<(), NativeError> {
        match self.check_account() {
            Ok(()) => return Ok(()),
            Err(NativeError::DeviceUnconfigured) => {}
            Err(error) => return Err(error),
        }
        let api = self
            .account_api
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?;
        path_string(path)?;
        let id = crate::device::load_or_create(path)?;
        let mut native_status = 0;
        // SAFETY: 标识与结果缓冲在同一线程存活至调用返回。
        let status = unsafe { (api.prepare_device)(id.as_ptr(), &mut native_status) };
        if status != 0 {
            return Err(NativeError::DeviceConfiguration(if native_status != 0 {
                native_status
            } else {
                status
            }));
        }
        self.check_account()
    }
    fn authenticate(
        &mut self,
        interaction: Arc<AuthInteraction>,
    ) -> Result<AccountState, NativeError> {
        self.check_account()?;
        let api = self
            .account_api
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?;
        let ptr = self
            .account
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?
            .0;
        let transfer = crate::network::begin(&interaction)?;
        if let Some(error) = interaction.interruption() {
            return Err(error);
        }
        let mut report = ffi_account::AuthenticationReport::default();
        // SAFETY: the Arc retains callback state until the synchronous native
        // authentication returns, even when the async waiter has been dropped.
        let result = unsafe {
            (api.authenticate)(
                ptr,
                ffi_account::callback,
                Arc::as_ptr(&interaction).cast_mut().cast(),
                &mut report,
            )
        };
        if let Some(error) = interaction.interruption() {
            return Err(error);
        }
        if result != 0 {
            let message = CStr::from_bytes_until_nul(&report.customer_message)
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(NativeError::AuthenticationResponse {
                code: report.account.status,
                service: report.service_status,
                transport: transfer.status(),
                message,
            });
        }
        Ok(api.state(ptr, report.account))
    }
    fn close_account(&mut self) -> Result<(), NativeError> {
        self.media.close_all()?;
        self.lyrics.close_all()?;
        self.library_access.close_all()?;
        if let (Some(api), Some((ptr, _))) = (&self.account_api, self.account.take()) {
            // SAFETY: no authentication is running on this serialized owner.
            if unsafe { (api.close)(ptr) } != 0 {
                return Err(NativeError::Authentication(-3));
            }
        }
        Ok(())
    }
    fn probe_asset(&mut self, song: u64) -> Result<AssetProbe, NativeError> {
        self.check_account()?;
        let api = self
            .account_api
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?;
        let (account, _) = self
            .account
            .as_ref()
            .ok_or(NativeError::AccountUnavailable)?;
        let probe = api.probe_asset.ok_or_else(|| {
            NativeError::MissingSymbol("cestbon_account_probe_asset_protocol".into())
        })?;
        let mut report = ffi_account::AssetReport::default();
        // SAFETY: 账号上下文和报告由原生调用线程持有至验证完成。
        let result = unsafe { probe(*account, song, &mut report) };
        if result != 0 {
            return Err(NativeError::AssetProbe(result));
        }
        let protection_protocol = CStr::from_bytes_until_nul(&report.protection_protocol)
            .ok()
            .filter(|name| !name.is_empty())
            .map(|name| name.to_string_lossy().into_owned());
        Ok(AssetProbe {
            has_asset: report.has_asset != 0,
            service_status: report.service_status,
            has_protection: protection_protocol.is_some(),
            protection_protocol,
        })
    }
}
fn path_string(path: &Path) -> Result<CString, NativeError> {
    if !path.is_absolute() {
        return Err(NativeError::InvalidPath(path.to_owned()));
    }
    CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| NativeError::InvalidPath(path.to_owned()))
}
fn check_elf(path: &Path) -> Result<(), NativeError> {
    let mut header = [0; 20];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|e| NativeError::Load {
            path: path.to_owned(),
            reason: e.to_string(),
        })?;
    if &header[..6] != b"\x7fELF\x02\x01" || header[16..20] != [3, 0, 62, 0] {
        return Err(NativeError::WrongElf(path.to_owned()));
    }
    Ok(())
}
unsafe fn symbol<T: Copy>(library: &Library, name: &[u8]) -> Result<T, NativeError> {
    // SAFETY: each call supplies the C function type from loader_api.h/dlfcn.h.
    unsafe { library.get::<T>(name) }.map(|s| *s).map_err(|_| {
        NativeError::MissingSymbol(String::from_utf8_lossy(name).trim_end_matches('\0').into())
    })
}
fn loader_error(error: Error) -> String {
    // SAFETY: called only on the owner thread after a loader error. The loader's
    // borrowed NUL-terminated string is copied before another loader call.
    let message = unsafe { error() };
    if message.is_null() {
        "loader returned no diagnostic".into()
    } else {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    }
}
fn initialization_error(diagnostic: &[u8]) -> NativeError {
    let end = diagnostic
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(diagnostic.len());
    NativeError::Initialization(String::from_utf8_lossy(&diagnostic[..end]).into())
}
fn load_android(open: Open, error: Error, path: &Path) -> Result<*mut c_void, NativeError> {
    let name = path_string(path)?;
    check_elf(path)?;
    // SAFETY: fixed libhybris API, initialized on this thread; owned path lives
    // through the call. RTLD_NOW resolves errors before publishing readiness.
    let handle = unsafe { open(name.as_ptr(), 2) };
    if handle.is_null() {
        Err(NativeError::Load {
            path: path.to_owned(),
            reason: loader_error(error),
        })
    } else {
        Ok(handle)
    }
}
pub(super) fn load(config: &RuntimeConfig) -> Result<Box<dyn Backend>, NativeError> {
    if !cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) {
        return Err(NativeError::UnsupportedPlatform);
    }
    let linker = path_string(&config.linker)?;
    let libraries = path_string(&config.libraries)?;
    path_string(&config.host_library)?;
    path_string(&config.shim)?;
    check_elf(&config.host_library)?;
    // Bionic reads its own Android directories through the loader's getenv
    // hook. They are prepared before any Android library is loaded.
    let roots = crate::android::AndroidRoots::prepare(&config.state)?;
    let data_root = path_string(roots.data())?;
    let system_root = path_string(roots.system())?;
    let host = open_host(&config.host_library)?;
    let host = Box::leak(Box::new(host));
    // SAFETY: signatures are the versioned project's fixed loader contract.
    let (initialize, open, resolve, error) = unsafe {
        (
            symbol::<Initialize>(host, b"cestbon_hybris_initialize\0")?,
            symbol::<Open>(host, b"hybris_dlopen\0")?,
            symbol::<Symbol>(host, b"hybris_dlsym\0")?,
            symbol::<Error>(host, b"hybris_dlerror\0")?,
        )
    };
    let mut diagnostic = [0u8; 1024];
    // SAFETY: caller-owned, bounded output; all input strings live through call.
    if unsafe {
        initialize(
            23,
            linker.as_ptr(),
            libraries.as_ptr(),
            data_root.as_ptr(),
            system_root.as_ptr(),
            diagnostic.as_mut_ptr().cast(),
            diagnostic.len(),
        )
    } != 0
    {
        return Err(initialization_error(&diagnostic));
    }
    load_android(open, error, &config.libraries.join("libc++_shared.so"))?;
    type Hook =
        unsafe extern "C" fn(unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void);
    // SAFETY: this optional fixed libhybris export is present in the real runtime.
    let network_ready =
        if let Ok(register) = unsafe { symbol::<Hook>(host, b"hybris_set_hook_callback\0") } {
            // SAFETY: the fixed loader publishes these paths to Bionic's own
            // environment after libc is loaded, before opening Apple libraries.
            let publish_roots =
                unsafe { symbol::<PublishRoots>(host, b"cestbon_hybris_set_android_roots\0")? };
            if unsafe {
                publish_roots(
                    data_root.as_ptr(),
                    system_root.as_ptr(),
                    diagnostic.as_mut_ptr().cast(),
                    diagnostic.len(),
                )
            } != 0
            {
                return Err(initialization_error(&diagnostic));
            }
            let curl = load_android(open, error, &config.libraries.join("libcurl.so"))?;
            // SAFETY: fixed native libcurl C ABI; resolve originals before installing our hook.
            let (setopt, perform, getinfo) = unsafe {
                (
                    resolve(curl, c"curl_easy_setopt".as_ptr()),
                    resolve(curl, c"curl_easy_perform".as_ptr()),
                    resolve(curl, c"curl_easy_getinfo".as_ptr()),
                )
            };
            if setopt.is_null() || perform.is_null() || getinfo.is_null() {
                return Err(NativeError::MissingSymbol(
                    "native libcurl transport".into(),
                ));
            }
            // SAFETY: signatures follow the stable libcurl easy interface on x86_64.
            crate::network::install(
                unsafe { std::mem::transmute::<*mut c_void, crate::network::Setopt>(setopt) },
                unsafe { std::mem::transmute::<*mut c_void, crate::network::Perform>(perform) },
                unsafe { std::mem::transmute::<*mut c_void, crate::network::GetInfo>(getinfo) },
            )?;
            // SAFETY: callback and transport state have process lifetime.
            unsafe { register(crate::network::hook) };
            true
        } else {
            false
        };
    for name in [
        "libmediaplatform.so",
        "libstoreservicescore.so",
        "libCoreFP.so",
        "libCoreLSKD.so",
        "libCoreADI.so",
        "libandroidappmusic.so",
    ] {
        load_android(open, error, &config.libraries.join(name))?;
    }
    let shim = load_android(open, error, &config.shim)?;
    // SAFETY: fixed shim export; loader returns a function pointer or null.
    let address = unsafe { resolve(shim, c"cestbon_apple_abi_probe".as_ptr()) };
    if address.is_null() {
        return Err(NativeError::MissingSymbol("cestbon_apple_abi_probe".into()));
    }
    // SAFETY: the matched C header defines int probe(ProbeReport*). No raw
    // pointers or foreign ownership leave this module.
    let probe = unsafe { std::mem::transmute::<*mut c_void, Probe>(address) };
    // SAFETY: these optional exports belong to the same fixed shim. Old
    // diagnostic-only shims remain usable for the non-account ABI probe.
    let account_open = unsafe { resolve(shim, c"cestbon_account_open".as_ptr()) };
    let account_api = if account_open.is_null() {
        None
    } else {
        let get = |name: &CStr| {
            // SAFETY: borrowed literal and retained shim handle.
            let ptr = unsafe { resolve(shim, name.as_ptr()) };
            if ptr.is_null() {
                Err(NativeError::MissingSymbol(name.to_string_lossy().into()))
            } else {
                Ok(ptr)
            }
        };
        // SAFETY: types match shim/api.h, confirmed by the native build.
        Some(unsafe {
            ffi_account::Api {
                open: std::mem::transmute::<*mut c_void, ffi_account::Open>(account_open),
                status: std::mem::transmute::<*mut c_void, ffi_account::Status>(get(
                    c"cestbon_account_status",
                )?),
                name: get(c"cestbon_account_name")
                    .ok()
                    .map(|address| std::mem::transmute::<*mut c_void, ffi_account::Name>(address)),
                authenticate: std::mem::transmute::<*mut c_void, ffi_account::Authenticate>(get(
                    c"cestbon_account_authenticate_detailed",
                )?),
                preflight: std::mem::transmute::<*mut c_void, ffi_account::Preflight>(get(
                    c"cestbon_account_preflight",
                )?),
                prepare_device: std::mem::transmute::<*mut c_void, ffi_account::PrepareDevice>(
                    get(c"cestbon_account_prepare_device")?,
                ),
                close: std::mem::transmute::<*mut c_void, ffi_account::Close>(get(
                    c"cestbon_account_close",
                )?),
                probe_asset: get(c"cestbon_account_probe_asset_protocol")
                    .ok()
                    .map(|address| {
                        std::mem::transmute::<*mut c_void, ffi_account::ProbeAsset>(address)
                    }),
            }
        })
    };
    Ok(Box::new(Loaded {
        probe,
        account_api,
        account: None,
        network_ready,
        media: crate::ffi_media::MediaState::new(unsafe {
            crate::ffi_media::Api::resolve(|name| {
                let pointer = resolve(shim, name.as_ptr());
                (!pointer.is_null()).then_some(pointer)
            })
        }),
        lyrics: crate::ffi_lyrics::LyricsState::new(unsafe {
            crate::ffi_lyrics::Api::resolve(|name| {
                let pointer = resolve(shim, name.as_ptr());
                (!pointer.is_null()).then_some(pointer)
            })
        }),
        library_access: crate::ffi_library_access::AccessState::new(unsafe {
            crate::ffi_library_access::Api::resolve(|name| {
                let pointer = resolve(shim, name.as_ptr());
                (!pointer.is_null()).then_some(pointer)
            })
        }),
        _owner: PhantomData,
    }))
}

#[cfg(unix)]
fn open_host(path: &Path) -> Result<Library, NativeError> {
    use libloading::os::unix::{Library as UnixLibrary, RTLD_LOCAL, RTLD_NOW};
    // SAFETY: explicit local runtime chosen by the user, fixed native profile.
    // Constructors execute on the owner thread. NOW detects unresolved host
    // dependencies before calling any function; LOCAL avoids interposition.
    unsafe { UnixLibrary::open(Some(path), RTLD_NOW | RTLD_LOCAL) }
        .map(Library::from)
        .map_err(|e| NativeError::Load {
            path: path.to_owned(),
            reason: e.to_string(),
        })
}
#[cfg(not(unix))]
fn open_host(_: &Path) -> Result<Library, NativeError> {
    Err(NativeError::UnsupportedPlatform)
}
