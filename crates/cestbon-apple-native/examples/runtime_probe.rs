//! Initializes a complete runtime with a fresh signed-out account, without credentials.
use cestbon_apple_native::{NativeRuntime, RuntimeBundle};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 1 {
        return Err("usage: runtime_probe COMPLETE_RUNTIME_DIRECTORY".into());
    }
    let state = std::env::temp_dir().join(format!("cestbon-runtime-probe-{}", std::process::id()));
    std::fs::create_dir(&state)?;
    let config = RuntimeBundle::from_directory(args[0].clone().into())
        .prepare(state.join("android"))
        .await?;
    let runtime = NativeRuntime::shared()?;
    let capabilities = runtime.initialize(config).await?;
    let abi = runtime.probe().await?;
    runtime.prepare_account(state.join("device-id")).await?;
    runtime.check_account().await?;
    let account = runtime.open_account(state.join("account")).await?;
    if account.has_account {
        return Err("fresh account fixture unexpectedly contains an account".into());
    }
    runtime.close_account().await?;
    std::fs::remove_dir_all(state)?;
    println!(
        "runtime_ready={} account_ready={} signed_out=true same_pid={} string={} http={} exception={}",
        capabilities.abi_loaded,
        capabilities.account,
        abi.process_id == std::process::id(),
        abi.string_roundtrip,
        abi.http_header_roundtrip,
        abi.exception_contained,
    );
    Ok(())
}
