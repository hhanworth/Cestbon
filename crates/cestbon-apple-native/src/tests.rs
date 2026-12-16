use super::*;
use std::sync::{
    Condvar,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

fn config() -> RuntimeConfig {
    RuntimeConfig::from_directories("/native".into(), "/runtime".into())
}
struct Mock {
    owner: std::thread::ThreadId,
    dropped: Arc<AtomicBool>,
}
impl Backend for Mock {
    fn probe(&mut self) -> Result<AbiProbe, NativeError> {
        assert_eq!(self.owner, std::thread::current().id());
        Ok(AbiProbe {
            process_id: std::process::id(),
            string_roundtrip: true,
            http_header_roundtrip: true,
            exception_contained: true,
        })
    }
}
impl Drop for Mock {
    fn drop(&mut self) {
        assert_eq!(self.owner, std::thread::current().id());
        self.dropped.store(true, Ordering::Release);
    }
}
fn mock() -> Box<dyn Backend> {
    Box::new(Mock {
        owner: std::thread::current().id(),
        dropped: Arc::default(),
    })
}
#[tokio::test]
async fn concurrent_initialization_uses_one_owner_and_one_loader() {
    let caller = std::thread::current().id();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let runtime = NativeRuntime::spawn(
        Box::new(move |_| {
            assert_ne!(caller, std::thread::current().id());
            count.fetch_add(1, Ordering::Relaxed);
            Ok(mock())
        }),
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(runtime.subscribe().borrow().phase, Phase::Dormant);
    assert_eq!(runtime.probe().await, Err(NativeError::NotInitialized));
    let (a, b) = tokio::join!(runtime.initialize(config()), runtime.initialize(config()));
    let expected = RuntimeCapabilities {
        abi_loaded: true,
        account: false,
        playback: false,
    };
    assert_eq!(a.unwrap(), expected);
    assert_eq!(b.unwrap(), expected);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        runtime.probe().await.unwrap().process_id,
        std::process::id()
    );
    let mut changed = config();
    changed.linker = "/another/mm.so".into();
    assert_eq!(
        runtime.initialize(changed).await,
        Err(NativeError::RestartRequired)
    );
    assert_eq!(runtime.subscribe().borrow().phase, Phase::Ready);
}
#[tokio::test]
async fn failed_initialization_is_not_reentered() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let runtime = NativeRuntime::spawn(
        Box::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Err(NativeError::MissingSymbol("probe".into()))
        }),
        Duration::from_secs(2),
    )
    .unwrap();
    let failure = runtime.initialize(config()).await.unwrap_err();
    assert_eq!(runtime.initialize(config()).await, Err(failure.clone()));
    assert_eq!(runtime.probe().await, Err(failure));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(runtime.subscribe().borrow().phase, Phase::Failed);
}
#[tokio::test]
async fn timeout_does_not_cancel_native_execution_or_publish_late_success() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let blocked = gate.clone();
    let dropped = Arc::new(AtomicBool::new(false));
    let alive = dropped.clone();
    let (entered, entry) = oneshot::channel();
    let runtime = NativeRuntime::spawn(
        Box::new(move |_| {
            let object = Mock {
                owner: std::thread::current().id(),
                dropped: alive,
            };
            entered.send(()).unwrap();
            let (lock, wake) = &*blocked;
            let _guard = wake
                .wait_while(lock.lock().unwrap(), |released| !*released)
                .unwrap();
            Ok(Box::new(object))
        }),
        Duration::from_millis(100),
    )
    .unwrap();
    let task_runtime = runtime.clone();
    let task = tokio::spawn(async move { task_runtime.initialize(config()).await });
    entry.await.unwrap();
    assert_eq!(
        task.await.unwrap(),
        Err(NativeError::Timeout(Operation::Initialize))
    );
    assert!(!dropped.load(Ordering::Acquire));
    assert_eq!(runtime.subscribe().borrow().phase, Phase::Unavailable);
    *gate.0.lock().unwrap() = true;
    gate.1.notify_one();
    // A queued reply synchronizes with the owner after the native load returns.
    let (send, receive) = oneshot::channel();
    runtime.0.commands.try_send(Command::Probe(send)).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), receive)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(!dropped.load(Ordering::Acquire));
    assert!(matches!(
        runtime.initialize(config()).await,
        Err(NativeError::Timeout(_))
    ));
    assert!(runtime.probe().await.is_err());
    assert_eq!(runtime.subscribe().borrow().phase, Phase::Unavailable);
}
#[tokio::test]
async fn dropped_waiter_does_not_unload_the_runtime() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let blocked = gate.clone();
    let (entered, entry) = oneshot::channel();
    let runtime = NativeRuntime::spawn(
        Box::new(move |_| {
            entered.send(()).unwrap();
            let (lock, wake) = &*blocked;
            let _guard = wake
                .wait_while(lock.lock().unwrap(), |released| !*released)
                .unwrap();
            Ok(mock())
        }),
        Duration::from_secs(2),
    )
    .unwrap();
    let task_runtime = runtime.clone();
    let task = tokio::spawn(async move { task_runtime.initialize(config()).await });
    entry.await.unwrap();
    task.abort();
    let _ = task.await;
    *gate.0.lock().unwrap() = true;
    gate.1.notify_one();
    assert!(runtime.initialize(config()).await.unwrap().abi_loaded);
    assert!(runtime.probe().await.is_ok());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod dynamic {
    use super::*;
    use std::{fs, path::Path, process::Command};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn compile(input: &Path, output: &Path, flags: &[&str]) {
        let result = Command::new("cc")
            .args(["-shared", "-fPIC", "-pthread"])
            .args(flags)
            .arg(input)
            .arg("-ldl")
            .arg("-o")
            .arg(output)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fn fixture(omit_probe: bool) -> (Fixture, RuntimeConfig) {
        let base = std::env::temp_dir().join(format!(
            "cestbon-native-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for sub in ["hybris/linker", "android", "lib64"] {
            fs::create_dir_all(base.join(sub)).unwrap();
        }
        compile(
            &source.join("host.c"),
            &base.join("hybris/libhybris-common.so"),
            &[],
        );
        let shim = base.join("android/libcestbon_apple_abi.so");
        compile(
            &source.join("shim.c"),
            &shim,
            if omit_probe { &["-DOMIT_PROBE"] } else { &[] },
        );
        for name in [
            "libc++_shared.so",
            "libmediaplatform.so",
            "libstoreservicescore.so",
            "libCoreFP.so",
            "libCoreLSKD.so",
            "libCoreADI.so",
            "libandroidappmusic.so",
        ] {
            fs::copy(&shim, base.join("lib64").join(name)).unwrap();
        }
        fs::copy(&shim, base.join("hybris/linker/mm.so")).unwrap();
        let config = RuntimeConfig::from_directories(base.clone(), base.clone());
        (Fixture(base), config)
    }
    #[tokio::test]
    async fn self_owned_dso_loads_and_runs_on_owner_without_changing_environment() {
        let (_fixture, config) = fixture(false);
        let vars = [
            "HYBRIS_LD_LIBRARY_PATH",
            "HYBRIS_LINKER_DIR",
            "HYBRIS_ANDROID_SDK_VERSION",
        ];
        let before = vars.map(std::env::var_os);
        let runtime = NativeRuntime::spawn(Box::new(ffi::load), Duration::from_secs(2)).unwrap();
        assert!(runtime.initialize(config).await.unwrap().abi_loaded);
        assert!(runtime.probe().await.unwrap().string_roundtrip);
        assert_eq!(before, vars.map(std::env::var_os));
    }
    #[tokio::test]
    async fn missing_linker_dso_and_symbol_return_errors_instead_of_exiting() {
        for case in ["linker", "library", "symbol", "wrong-isa", "host"] {
            let (_fixture, config) = fixture(case == "symbol");
            match case {
                "linker" => fs::remove_file(&config.linker).unwrap(),
                "library" => fs::remove_file(config.libraries.join("libCoreFP.so")).unwrap(),
                "host" => fs::remove_file(&config.host_library).unwrap(),
                "wrong-isa" => {
                    let mut bytes = fs::read(&config.shim).unwrap();
                    bytes[18] = 183;
                    fs::write(&config.shim, bytes).unwrap();
                }
                _ => (),
            }
            let runtime =
                NativeRuntime::spawn(Box::new(ffi::load), Duration::from_secs(2)).unwrap();
            let error = runtime.initialize(config).await.unwrap_err();
            match case {
                "linker" => assert!(matches!(error, NativeError::Initialization(_))),
                "library" | "host" => assert!(matches!(error, NativeError::Load { .. })),
                "symbol" => assert!(matches!(error, NativeError::MissingSymbol(_))),
                "wrong-isa" => assert!(matches!(error, NativeError::WrongElf(_))),
                _ => unreachable!(),
            }
            assert_eq!(runtime.subscribe().borrow().phase, Phase::Failed);
        }
    }
}

#[tokio::test]
async fn native_object_is_released_by_the_owner_after_admission_closes() {
    struct NotifyDrop(Option<oneshot::Sender<std::thread::ThreadId>>);
    impl Backend for NotifyDrop {
        fn probe(&mut self) -> Result<AbiProbe, NativeError> {
            Err(NativeError::ProbeFailed)
        }
    }
    impl Drop for NotifyDrop {
        fn drop(&mut self) {
            let _ = self.0.take().unwrap().send(std::thread::current().id());
        }
    }
    let (created, create) = oneshot::channel();
    let (destroyed, destroy) = oneshot::channel();
    let runtime = NativeRuntime::spawn(
        Box::new(move |_| {
            created.send(std::thread::current().id()).unwrap();
            Ok(Box::new(NotifyDrop(Some(destroyed))))
        }),
        Duration::from_secs(2),
    )
    .unwrap();
    runtime.initialize(config()).await.unwrap();
    let owner = create.await.unwrap();
    assert_ne!(owner, std::thread::current().id());
    drop(runtime);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), destroy)
            .await
            .unwrap()
            .unwrap(),
        owner
    );
}
