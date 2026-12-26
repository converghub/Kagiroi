use crate::cmd::build::{build_boot_image_async, build_kernel_async, build_user_programs_async};
use crate::cmd::verify::summarize_serial_log;
use crate::env::arch::TargetArch;
use crate::env::build_env::{apply_compile_rustflags, apply_fast_build_profile, cargo_profile_dir};
use crate::paths::out_paths;
use crate::qemu::autoscript::build_qmp_timed_actions;
use crate::qemu::qmp::TimedActionKind;
use crate::qemu::run::{QemuRunOutcome, RunOptions, RunQemuInput, run_qemu};
use crate::util::fs_utils::copy_file;
use abi::wasm_policy::SchedPlanV1;
use anyhow::{Context, Result, bail};
use flate2::{Compression, write::GzEncoder};
use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasmi::{Engine, Linker, Module, Store, TypedFunc};

/// The scheduling policy package the image build compiles for the Wasm policy
/// engine inside DisplayOS, and the target it compiles it for. The guest
/// linkage derivation names the package as a guest root and reads that
/// target's dep-info.
pub(crate) const WASM_POLICY_PACKAGE: &str = "wasm_policy_sched";
pub(crate) const WASM_POLICY_TARGET: &str = "wasm32-unknown-unknown";

#[derive(Debug, Serialize, Clone)]
pub struct PlanSummary {
    pub version: u32,
    pub base_timeslice_ms: u32,
    pub max_timeslice_ms: u32,
    pub bands: Vec<BandSummary>,
    pub entry_count: u16,
    pub default_policy: u16,
}

#[derive(Debug, Serialize, Clone)]
pub struct BandSummary {
    pub weight_ppm: u32,
    pub min_share_ppm: u32,
    pub max_latency_ms: u32,
}

#[derive(Debug, Clone)]
pub struct WasmPolicyArtifacts {
    pub wasm_out: PathBuf,
    pub plan_json: PathBuf,
    pub summary: PlanSummary,
}

fn ensure_target_installed(target: &str) -> Result<()> {
    let output = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
        .context("rustup target list --installed 実行に失敗しました")?;
    let installed = String::from_utf8_lossy(&output.stdout);
    if installed.lines().any(|line| line.trim() == target) {
        return Ok(());
    }
    println!("🔧 wasm ターゲット {target} を追加します...");
    let status = Command::new("rustup")
        .args(["target", "add", target])
        .status()
        .context("rustup target add 実行に失敗しました")?;
    if !status.success() {
        bail!("rustup target add {target} が失敗しました (status={status})");
    }
    Ok(())
}

fn locate_policy_wasm(release: bool) -> Result<PathBuf> {
    let mut path = out_paths::resolve_cargo_target_dir();
    path.push(WASM_POLICY_TARGET);
    path.push(cargo_profile_dir(release));
    path.push(format!("{WASM_POLICY_PACKAGE}.wasm"));
    if path.exists() {
        Ok(path)
    } else {
        bail!(
            "wasm_policy_sched.wasm が見つかりません: {}",
            path.display()
        )
    }
}

fn write_json<P: AsRef<Path>>(path: P, value: &impl Serialize) -> Result<()> {
    let path_ref = path.as_ref();
    if let Some(parent) = path_ref.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("ディレクトリ作成に失敗: {}", parent.display()))?;
    }
    let data = serde_json::to_vec_pretty(value)?;
    fs::write(path_ref, data)
        .with_context(|| format!("JSON 書き込みに失敗: {}", path_ref.display()))
}

fn gzip_file(src: &Path, dst: &Path) -> Result<u64> {
    let bytes =
        fs::read(src).with_context(|| format!("gzip 入力読み込み失敗: {}", src.display()))?;
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(&bytes)?;
    let encoded = encoder.finish()?;
    fs::write(dst, &encoded)?;
    Ok(encoded.len() as u64)
}

fn instantiate_plan(wasm_path: &Path) -> Result<SchedPlanV1> {
    let engine = Engine::default();
    let wasm_bytes = fs::read(wasm_path)
        .with_context(|| format!("wasm モジュールの読み込みに失敗: {}", wasm_path.display()))?;
    let module = Module::new(&engine, wasm_bytes)
        .with_context(|| format!("wasm モジュールの解析に失敗: {}", wasm_path.display()))?;
    let linker = Linker::new(&engine);
    let mut store = Store::new(&engine, ());
    let instance = linker.instantiate(&mut store, &module)?.start(&mut store)?;
    let memory = instance
        .get_memory(&mut store, "memory")
        .context("wasm エクスポート memory が見つかりません")?;

    let ptr_func: TypedFunc<u32, i32> = instance
        .get_typed_func(&mut store, "get_sched_plan_ptr")
        .context("get_sched_plan_ptr が見つかりません")?;
    let len_func: TypedFunc<(), i32> = instance
        .get_typed_func(&mut store, "get_sched_plan_len")
        .context("get_sched_plan_len が見つかりません")?;

    let len = len_func.call(&mut store, ())? as usize;
    let ptr = ptr_func.call(&mut store, 0)? as u32 as usize;
    let data = memory
        .data(&store)
        .get(ptr..ptr + len)
        .context("SchedPlanV1 を読み出せませんでした")?;

    if data.len() < core::mem::size_of::<SchedPlanV1>() {
        bail!(
            "SchedPlanV1 のサイズが不足しています ({} bytes)",
            data.len()
        );
    }
    let mut plan = SchedPlanV1::default();
    let plan_bytes: &mut [u8] = unsafe {
        core::slice::from_raw_parts_mut(
            &mut plan as *mut SchedPlanV1 as *mut u8,
            core::mem::size_of::<SchedPlanV1>(),
        )
    };
    plan_bytes.copy_from_slice(&data[..plan_bytes.len()]);
    Ok(plan)
}

fn summarize_plan(plan: &SchedPlanV1) -> PlanSummary {
    let mut bands = Vec::new();
    for band in plan
        .policy
        .bands
        .iter()
        .take(plan.policy.band_count as usize)
    {
        bands.push(BandSummary {
            weight_ppm: band.weight_ppm,
            min_share_ppm: band.min_share_ppm,
            max_latency_ms: band.max_latency_ms,
        });
    }
    PlanSummary {
        version: plan.policy.version,
        base_timeslice_ms: plan.policy.base_timeslice_ms,
        max_timeslice_ms: plan.policy.max_timeslice_ms,
        bands,
        entry_count: plan.entry_count,
        default_policy: plan.policy.policy,
    }
}

pub async fn build_wasm_policy(
    _arch: TargetArch,
    release: bool,
    out_dir: &Path,
) -> Result<WasmPolicyArtifacts> {
    ensure_target_installed(WASM_POLICY_TARGET)?;

    println!(
        "⚙️ wasm_policy_sched をビルドします ({})...",
        cargo_profile_dir(release)
    );
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    cmd.args([
        "build",
        "--package",
        WASM_POLICY_PACKAGE,
        "--target",
        WASM_POLICY_TARGET,
    ]);
    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .context("wasm_policy_sched のビルドに失敗しました")?;
    if !status.success() {
        bail!("wasm_policy_sched ビルドが失敗しました");
    }

    let wasm_src = locate_policy_wasm(release)?;
    fs::create_dir_all(out_dir)?;
    let wasm_out = out_dir.join("policy_demo.wasm");
    copy_file(&wasm_src, &wasm_out)?;

    let plan = instantiate_plan(&wasm_out)?;
    let plan_bytes: &[u8] = unsafe {
        core::slice::from_raw_parts(
            &plan as *const SchedPlanV1 as *const u8,
            core::mem::size_of::<SchedPlanV1>(),
        )
    };
    let plan_bin = out_dir.join("plan.bin");
    fs::write(&plan_bin, plan_bytes)?;

    let summary = summarize_plan(&plan);
    let plan_json = out_dir.join("plan.json");
    write_json(&plan_json, &summary)?;

    let wasm_gzip_out = out_dir.join("policy_demo.wasm.gz");
    gzip_file(&wasm_out, &wasm_gzip_out)?;

    let meta = serde_json::json!({
        "built_at_unix_ms": SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        "release": release,
        "wasm_size": fs::metadata(&wasm_out).map(|m| m.len()).unwrap_or(0),
        "wasm_gzip_size": fs::metadata(&wasm_gzip_out).map(|m| m.len()).unwrap_or(0),
    });
    write_json(out_dir.join("meta.json"), &meta)?;

    Ok(WasmPolicyArtifacts {
        wasm_out,
        plan_json,
        summary,
    })
}

pub async fn run_shadow_qemu(
    arch: TargetArch,
    qemu_bin: Option<String>,
    release: bool,
    timeout_secs: u64,
) -> Result<QemuRunOutcome> {
    println!(
        "⚙️ 影武者 QEMU を headless で起動します (timeout={}s)...",
        timeout_secs
    );
    build_user_programs_async(arch, release).await?;
    build_kernel_async(arch, release).await?;
    build_boot_image_async(arch, release).await?;

    let mut run_opts = RunOptions {
        arch,
        qemu_binary: qemu_bin,
        headless: true,
        timeout: Some(Duration::from_secs(timeout_secs)),
        qmp_event_log: true,
        ..RunOptions::default()
    };

    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0))
        .as_micros();
    let pipe_path = out_paths::resolve_run_dir().join(format!(
        "serial-wasm-shadow-{}-{}",
        std::process::id(),
        micros
    ));
    run_opts.serial_pipe_path = Some(pipe_path.clone());

    let actions = vec![
        (Duration::from_millis(0), TimedActionKind::WaitShellReady),
        (
            Duration::from_millis(200),
            TimedActionKind::Serial("route 0".to_string()),
        ),
        (
            Duration::from_secs(4),
            TimedActionKind::Serial("sched demo".to_string()),
        ),
        (
            Duration::from_secs(7),
            TimedActionKind::Serial("ps".to_string()),
        ),
        (
            Duration::from_secs(timeout_secs.saturating_sub(5).max(10)),
            TimedActionKind::Hmp("system_powerdown".to_string()),
        ),
    ];
    let timed_actions =
        build_qmp_timed_actions(actions, Some(pipe_path), run_opts.serial_fifo_log.clone());

    let outcome = run_qemu(RunQemuInput {
        release,
        serial_input: true,
        smp: Some(1),
        qemu_debug: false,
        virtio_blk: None,
        run_opts: &run_opts,
        extra_qemu_args: &[],
        timed_actions,
        exact_primary_serial_runtime: None,
    })?;

    summarize_serial_log(Path::new("serial.log"), outcome.timed_out)?;
    Ok(outcome)
}

/// The preview server of the Dawn page, on 127.0.0.1. Unlike
/// `python3 -m http.server`, it refuses a request whose Host is another name.
fn demo_server_command(out_dir: &Path, port: u16) -> Command {
    let mut cmd = Command::new("python3");
    cmd.args(["-I", "-S", "scripts/serve_dawn_web.py", "--directory"])
        .arg(out_dir)
        .arg("--port")
        .arg(port.to_string());
    cmd
}

pub async fn build_web_demo(
    arch: TargetArch,
    release: bool,
    out_dir: &Path,
    serve: bool,
    port: u16,
    shadow: bool,
    qemu_bin: Option<String>,
) -> Result<()> {
    if out_dir.exists() {
        fs::remove_dir_all(out_dir)
            .with_context(|| format!("出力ディレクトリのクリアに失敗: {}", out_dir.display()))?;
    }
    fs::create_dir_all(out_dir)?;

    let artifacts = build_wasm_policy(arch, release, out_dir).await?;
    let asset_dir = PathBuf::from("web/wasm-web-demo");
    for file in ["index.html", "loader.js", "style.css"] {
        copy_file(&asset_dir.join(file), &out_dir.join(file))?;
    }

    let summary_path = out_dir.join("summary.json");
    write_json(&summary_path, &artifacts.summary)?;

    if shadow {
        let outcome = run_shadow_qemu(arch, qemu_bin.clone(), release, 40).await?;
        println!(
            "🕒 shadow run: {:.2}s (timeout={})",
            outcome.duration.as_secs_f32(),
            outcome.timed_out
        );
        if Path::new("serial.log").exists() {
            copy_file(Path::new("serial.log"), &out_dir.join("serial-shadow.log"))?;
        }
    }

    if serve {
        println!("🌐 ローカルサーバーを起動します: http://127.0.0.1:{port}");
        let mut cmd = demo_server_command(out_dir, port);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());
        let mut child = cmd
            .spawn()
            .context("ローカルHTTPサーバー起動に失敗しました")?;
        let status = child
            .wait()
            .context("HTTPサーバー終了を待機中に失敗しました")?;
        if !status.success() {
            bail!("ローカルHTTPサーバーが異常終了しました: status={status}");
        }
    }

    Ok(())
}

pub async fn run_wasm_policy_cmd(
    arch: TargetArch,
    qemu_bin: Option<String>,
    release: bool,
    out_dir: &Path,
    shadow: bool,
    shadow_timeout: u64,
) -> Result<()> {
    let artifacts = build_wasm_policy(arch, release, out_dir).await?;
    println!(
        "✅ wasm policy 出力: {}, plan: {}",
        artifacts.wasm_out.display(),
        artifacts.plan_json.display()
    );
    if shadow {
        run_shadow_qemu(arch, qemu_bin, release, shadow_timeout).await?;
    }
    Ok(())
}

#[test]
fn the_demo_answers_only_this_computers_own_pages() -> Result<()> {
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpStream;

    let site = tempfile::tempdir()?;
    fs::write(site.path().join("index.html"), "demo page")?;
    let mut server = demo_server_command(site.path(), 0)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut url = String::new();
    let answers = (|| -> Result<Vec<String>> {
        BufReader::new(server.stdout.take().context("stdout")?).read_line(&mut url)?;
        let address = url
            .trim()
            .trim_start_matches("http://")
            .trim_end_matches('/');
        [address, "attacker.example"]
            .into_iter()
            .map(|host| {
                let mut stream = TcpStream::connect(address)?;
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                write!(
                    stream,
                    "GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
                )?;
                let mut answer = String::new();
                stream.read_to_string(&mut answer)?;
                Ok(answer)
            })
            .collect()
    })();
    server.kill()?;
    server.wait()?;
    let answers = answers?;
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(answers[0].starts_with("HTTP/1.1 200 ") && answers[0].ends_with("demo page"));
    assert!(answers[1].starts_with("HTTP/1.1 403 ") && !answers[1].contains("demo page"));
    Ok(())
}

#[cfg(test)]
/// Construct a complete, source-defined WebAssembly module for the service
/// trials. The guest must validate the section boundaries and function itself.
fn scalar_module(expression: &[u8]) -> Vec<u8> {
    assert!((1..=64).contains(&expression.len()));
    let mut module =
        hex::decode("0061736d0100000001070160027f7f017f03020100070801046e6578740000").unwrap();
    let n = expression.len() as u8;
    module.extend([0x0a, n + 4, 1, n + 2, 0]);
    module.extend_from_slice(expression);
    module.push(0x0b);
    module
}

#[test]
fn resident_scalar_matches_wasmi_for_all_admitted_opcodes_and_immediates() {
    use libos_common::wasm_scalar::Function;
    let engine = Engine::default();
    let linker = Linker::new(&engine);
    let mut expressions = vec![
        vec![0x20, 0, 0x45],
        vec![0x41, 3, 0x41, 1, 0x20, 1, 0x41, 2, 0x4b, 0x1b],
        vec![0x20, 0, 0x20, 1, 0x20, 0, 0x1b],
    ];
    expressions.extend((0..=127).map(|value| vec![0x41, value]));
    for op in [
        0x46, 0x49, 0x4b, 0x6a, 0x6b, 0x6c, 0x70, 0x71, 0x72, 0x73, 0x74, 0x76,
    ] {
        expressions.push(vec![0x20, 0, 0x20, 1, op]);
    }
    for expr in &expressions {
        let bytes = scalar_module(expr);
        let f = Function::load(&bytes).unwrap();
        let module = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(&engine, ());
        let instance = linker
            .instantiate(&mut store, &module)
            .unwrap()
            .start(&mut store)
            .unwrap();
        let reference = instance
            .get_typed_func::<(u32, u32), u32>(&mut store, "next")
            .unwrap();
        let values = [
            0,
            1,
            2,
            3,
            4,
            8,
            31,
            32,
            63,
            64,
            2048,
            0x7fff_ffff,
            0x8000_0000,
            u32::MAX,
        ];
        for x in values {
            for y in values {
                assert_eq!(
                    f.call(x, y),
                    reference.call(&mut store, (x, y)).ok(),
                    "{expr:?} {x} {y}"
                );
            }
        }
    }
}
