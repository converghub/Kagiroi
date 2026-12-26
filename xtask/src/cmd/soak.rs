use crate::cmd::run::{RunCommandArgs, RunContext, run_command};
use crate::env::arch::TargetArch;
use crate::paths::out_paths;
use crate::util::capture::count_unique_files;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct SoakCommandArgs {
    pub release: bool,
    pub no_build: bool,
    pub timeout: u64,
    pub screendump_seq: PathBuf,
    pub screendump_interval: u64,
    pub screendump_count: u32,
    pub min_unique_hashes: usize,
    pub virtio_blk: Option<PathBuf>,
    pub headless: bool,
}

fn sequence_png_paths(prefix: &Path, count: u32) -> Vec<PathBuf> {
    let base_dir = prefix
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = prefix
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("frame");
    let mut base = name.to_string();
    if base.to_ascii_lowercase().ends_with(".png") {
        base.truncate(base.len().saturating_sub(4));
    }
    if base.is_empty() {
        base = "frame".to_string();
    }
    (0..count)
        .map(|idx| base_dir.join(format!("{}-{:03}.png", base, idx)))
        .collect()
}

fn is_benign_error_counter_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("ERROR=0")
        && !upper.contains("[ERROR]")
        && !upper.contains("PANIC")
        && !upper.contains("PAGE FAULT")
}

fn is_benign_failed_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("FAILED=0") || upper.contains("FAILURES=0") || upper.contains("FAIL=0")
}

fn is_benign_error_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("[STORAGEOS] SELECT_RUNTIME FAILED NS=0 RUNTIMES=0 CONTEXTS=0 DEVICES=0")
        || (upper.contains("[STORAGEOS] COMPLETION ERROR") && upper.contains("ERR=NOTFOUND"))
        || (upper.contains("[STORAGELOG][COMPONENT=DISPLAYOS]")
            && upper.contains("EVENT=WAIT_COMPLETION_ERR")
            && (upper.contains("ERROR=NOTFOUND") || upper.contains("ERROR=WOULDBLOCK")))
        || (upper.contains("[FS][ERR] BLOCKDEV")
            && (upper.contains("ERR=NOTFOUND") || upper.contains("ERR=WOULDBLOCK")))
}

// StorageOS includes the word "error" even on success. Match the entire
// record from log_channel_event so a partial or interleaved write never
// hides a failed completion or a diagnostic from another service.
fn successful_storage_completion(line: &str) -> bool {
    let Some((seq, rest)) = line
        .strip_prefix("[STORAGEOS][CHANNEL] event=completed seq=")
        .and_then(|fields| fields.split_once(" opcode="))
    else {
        return false;
    };
    let Some(opcode) =
        rest.strip_suffix(" error_flag=0 reason=ok reason_code=0 acceptance_eligible=false")
    else {
        return false;
    };
    matches!(opcode, "read" | "write" | "identify" | "flush")
        && seq
            .parse::<u64>()
            .is_ok_and(|n| n > 0 && n < u64::MAX && n.to_string() == seq)
}

fn collect_critical_lines(path: &Path) -> Result<Vec<String>> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("ログ読み込みに失敗しました: {}", path.display()))?;
    let mut critical = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let upper = line.to_ascii_uppercase();
        if upper.contains("[STORAGEOS][CHANNEL] EVENT=COMPLETED") {
            if !successful_storage_completion(line) {
                critical.push(format!("{}:{}: {}", path.display(), idx + 1, line));
            }
            continue;
        }
        let severe =
            upper.contains("PANIC") || upper.contains("ERROR") || upper.contains("PAGE FAULT");
        let failed = upper.contains("FAILED") && !is_benign_failed_line(line);
        let ring_dma = upper.contains("[BOOTCHK][ERROR]")
            || upper.contains("RING CORRUPT")
            || (upper.contains("DMA")
                && (upper.contains("MISMATCH") || upper.contains("INCONSIST")));
        if ring_dma
            || (!is_benign_error_counter_line(line)
                && !is_benign_error_line(line)
                && (severe || failed))
        {
            critical.push(format!("{}:{}: {}", path.display(), idx + 1, line));
        }
    }
    Ok(critical)
}

fn newest_serial_fifo_logs(limit: usize) -> Vec<PathBuf> {
    let mut logs = Vec::new();
    let log_dir = out_paths::resolve_logs_dir();
    if let Ok(entries) = fs::read_dir(&log_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("serial.fifo-") || !name.ends_with(".log") {
                continue;
            }
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            logs.push((modified, entry.path()));
        }
    }
    logs.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    logs.into_iter().take(limit).map(|(_, p)| p).collect()
}

/// The guest reports its frame rate only while it draws; a guest that stopped
/// after boot leaves the last picture on the screen.
fn ensure_frames_were_drawn(path: &Path) -> Result<()> {
    let log = fs::read(path)
        .with_context(|| format!("ログ読み込みに失敗しました: {}", path.display()))?;
    if !String::from_utf8_lossy(&log).contains("[PERF][GUI] fps=") {
        bail!("soak: 画面の更新の記録（[PERF][GUI] fps=）がありません");
    }
    Ok(())
}

fn soak_run_args(
    arch: TargetArch,
    args: &SoakCommandArgs,
    mut virtio_blk: Option<PathBuf>,
) -> Result<RunCommandArgs> {
    // DisplayOS on Arm needs the bound PCI graphics and input devices. Keep
    // the soak independent of the interactive desktop's disk and renderer.
    let pci_iommu_input = arch == TargetArch::Aarch64;
    let qemu_extra = if pci_iommu_input {
        let mut devices = vec![
            "-device".into(),
            crate::cmd::desktop_run::display_device(
                "virtio-gpu-pci",
                libos_common::display_size::DisplaySize::DEFAULT,
            ),
        ];
        // Auto placement at slot 1 shares the GPU's INTx line (slot 5).
        // Use the desktop's fixed slot 6 for an existing test disk only.
        devices.extend(crate::cmd::desktop_run::disk_qemu_args(
            virtio_blk.take().as_deref(),
        )?);
        devices
    } else {
        Vec::new()
    };
    Ok(RunCommandArgs {
        release: args.release,
        serial_input: false,
        smp: None,
        no_build: args.no_build,
        qemu_debug: false,
        res: None,
        verify_serial: false,
        display_backend: None,
        verify_scenario: vec![],
        virtio_blk,
        virtio_blk_extra: None,
        with_net: true,
        net_isolated: true,
        hostfwd_udp: vec![],
        net_dump: None,
        virtio_input: !pci_iommu_input,
        pci_iommu_input,
        desktop: false,
        host_view: None,
        iommu: true,
        qemu_extra,
        headless: args.headless,
        timeout: Some(args.timeout),
        auto: false,
        storage_preset: false,
        summary: false,
        qmp_exec: vec![],
        screendump_seq: Some(args.screendump_seq.clone()),
        screendump_interval: Some(args.screendump_interval),
        screendump_count: Some(args.screendump_count),
        autoscript: None,
        autoscript_delay: None,
        auto_unlock: false,
        qmp_cmd: vec![],
    })
}

fn soak_disk(requested: Option<&Path>, default: &Path) -> Option<PathBuf> {
    if let Some(path) = requested {
        if path.exists() {
            Some(path.to_owned())
        } else {
            println!(
                "⚠️ soak: virtio-blk イメージが見つからないため未接続で実行します: {}",
                path.display()
            );
            None
        }
    } else {
        default.exists().then(|| default.to_owned())
    }
}

pub async fn run_soak(ctx: RunContext, args: SoakCommandArgs) -> Result<()> {
    let virtio_blk = soak_disk(args.virtio_blk.as_deref(), Path::new("virtio_test.img"));

    println!(
        "🧪 soak: timeout={}s screendump={} interval={}s count={} min_unique_hashes={}",
        args.timeout,
        args.screendump_seq.display(),
        args.screendump_interval,
        args.screendump_count,
        args.min_unique_hashes
    );

    let launch = soak_run_args(ctx.arch, &args, virtio_blk)?;
    run_command(ctx, launch).await?;

    let png_paths = sequence_png_paths(&args.screendump_seq, args.screendump_count);
    let missing: Vec<&PathBuf> = png_paths.iter().filter(|path| !path.exists()).collect();
    if !missing.is_empty() {
        let missing_joined = missing
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        bail!("soak: スクリーンダンプ不足: {}", missing_joined);
    }
    let unique_hashes = count_unique_files(&png_paths);
    println!(
        "🧪 soak: screendump unique_hashes={}/{}",
        unique_hashes, args.screendump_count
    );
    if unique_hashes < args.min_unique_hashes {
        bail!(
            "soak: 画面更新が不足しています (unique_hashes={} < min={})",
            unique_hashes,
            args.min_unique_hashes
        );
    }

    let serial_log = out_paths::resolve_logs_dir().join("serial.log");
    ensure_frames_were_drawn(&serial_log)?;

    let mut critical = collect_critical_lines(&serial_log)?;
    for fifo in newest_serial_fifo_logs(3) {
        critical.extend(collect_critical_lines(&fifo)?);
    }
    if !critical.is_empty() {
        let sample = critical.into_iter().take(20).collect::<Vec<_>>().join("\n");
        bail!("soak: 重要ログを検出しました\n{}", sample);
    }

    println!("✅ soak: serial/screendump 検証に合格しました");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        SoakCommandArgs, TargetArch, ensure_frames_were_drawn, is_benign_error_counter_line,
        is_benign_error_line, is_benign_failed_line, sequence_png_paths, soak_disk, soak_run_args,
    };
    use std::path::Path;

    fn sample_soak() -> SoakCommandArgs {
        SoakCommandArgs {
            release: false,
            no_build: false,
            timeout: 600,
            screendump_seq: "out/screenshots/soak/scanout.png".into(),
            screendump_interval: 30,
            screendump_count: 20,
            min_unique_hashes: 6,
            virtio_blk: None,
            headless: true,
        }
    }

    #[test]
    fn soak_attaches_the_bound_display_only_on_arm_and_keeps_capture_isolated() {
        let args = sample_soak();
        let arm = soak_run_args(TargetArch::Aarch64, &args, None).unwrap();
        let x86 = soak_run_args(TargetArch::X86_64, &args, None).unwrap();
        for launch in [&arm, &x86] {
            assert!(launch.headless && !launch.desktop && launch.host_view.is_none());
            assert!(launch.virtio_blk.is_none());
            assert!(launch.with_net && launch.net_isolated && launch.hostfwd_udp.is_empty());
            assert_eq!(launch.timeout, Some(600));
            assert_eq!(launch.screendump_seq.as_ref(), Some(&args.screendump_seq));
            assert_eq!(launch.screendump_interval, Some(30));
            assert_eq!(launch.screendump_count, Some(20));
        }
        assert!(arm.iommu && arm.pci_iommu_input && !arm.virtio_input);
        let mut devices = arm.qemu_extra;
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0], "-device");
        assert!(devices[1].starts_with("virtio-gpu-pci,"));
        for property in [
            "id=video0",
            "addr=0x5",
            "iommu_platform=on",
            "disable-legacy=on",
        ] {
            assert!(devices[1].split(',').any(|value| value == property));
        }
        crate::qemu::run::append_pci_iommu_input_workload(
            &mut devices,
            TargetArch::Aarch64,
            arm.iommu,
            arm.virtio_input,
            false,
        )
        .unwrap();
        for model in [
            "virtio-iommu-pci",
            "virtio-keyboard-pci",
            "virtio-mouse-pci",
        ] {
            assert!(devices.iter().any(|d| d.split(',').next() == Some(model)));
        }
        assert!(x86.virtio_input && !x86.pci_iommu_input && x86.qemu_extra.is_empty());
    }

    #[test]
    fn soak_uses_the_selected_disk_once_and_reserves_a_separate_arm_irq() {
        let args = sample_soak();
        let dir = tempfile::tempdir().unwrap();
        let default = dir.path().join("virtio_test.img");
        let selected = dir.path().join("soak.img");
        assert_eq!(soak_disk(None, &default), None);
        assert!(!default.exists());
        std::fs::write(&default, b"default").unwrap();
        assert_eq!(soak_disk(None, &default).as_ref(), Some(&default));
        assert_eq!(soak_disk(Some(&selected), &default), None);
        std::fs::write(&selected, b"test").unwrap();
        let image = soak_disk(Some(&selected), &default);
        let arm = soak_run_args(TargetArch::Aarch64, &args, image.clone()).unwrap();
        assert!(arm.virtio_blk.is_none() && arm.virtio_blk_extra.is_none());
        assert!(arm.pci_iommu_input && arm.net_isolated && !arm.desktop);
        let expected = format!(
            "if=none,id=desktop-disk,format=raw,file={}",
            selected.display()
        );
        assert_eq!(arm.qemu_extra.len(), 6);
        assert_eq!(arm.qemu_extra[2], "-drive");
        assert_eq!(arm.qemu_extra[3], expected);
        assert_eq!(arm.qemu_extra[4], "-device");
        assert_eq!(
            arm.qemu_extra[5],
            "virtio-blk-pci,drive=desktop-disk,addr=0x6,iommu_platform=on,disable-legacy=on"
        );
        assert!(soak_run_args(TargetArch::Aarch64, &args, Some("a,b.img".into())).is_err());
        let x86 = soak_run_args(TargetArch::X86_64, &args, image).unwrap();
        assert_eq!(x86.virtio_blk.as_ref(), Some(&selected));
        assert!(x86.qemu_extra.is_empty());
        assert_eq!(std::fs::read(default).unwrap(), b"default");
        assert_eq!(std::fs::read(selected).unwrap(), b"test");
    }

    #[test]
    fn sequence_png_paths_uses_three_digit_suffix() {
        let paths = sequence_png_paths(Path::new("out/screenshots/scanout.png"), 3);
        assert_eq!(
            paths[0].to_string_lossy(),
            "out/screenshots/scanout-000.png"
        );
        assert_eq!(
            paths[1].to_string_lossy(),
            "out/screenshots/scanout-001.png"
        );
        assert_eq!(
            paths[2].to_string_lossy(),
            "out/screenshots/scanout-002.png"
        );
    }

    #[test]
    fn a_guest_that_reported_no_frame_does_not_pass() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("serial.log");
        assert!(ensure_frames_were_drawn(&log).is_err());
        std::fs::write(&log, "[INIT] user = displayos\n").unwrap();
        assert!(ensure_frames_were_drawn(&log).is_err());
        // The guest can write bytes that are not UTF-8 while it starts.
        std::fs::write(&log, b"\xff\xfe\n[PERF][GUI] fps=60 ft_us=16000\n").unwrap();
        ensure_frames_were_drawn(&log).unwrap();
    }

    #[test]
    fn only_complete_successful_storage_channel_completions_are_quiet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("serial.log");
        let ok = concat!(
            "[STORAGEOS][CHANNEL] event=completed seq=5 opcode=write ",
            "error_flag=0 reason=ok reason_code=0 acceptance_eligible=false"
        );
        let mut lines = ["write", "read", "identify", "flush"]
            .map(|op| ok.replace("write", op))
            .join("\r\n");
        let bad = [
            ok.replace("error_flag=0", "error_flag=1"),
            ok.replace("error_flag=0", "error_flag=01"),
            ok.replace("reason=ok", "reason=file_not_found"),
            ok.replace("reason_code=0", "reason_code=502"),
            ok.replace("write", "unknown"),
            ok.replace("seq=5", "seq=0"),
            ok.replace("seq=5", "seq=05"),
            ok.replace("seq=5", "seq=18446744073709551615"),
            ok.replace("seq=5", "seq=18446744073709551616"),
            ok.replace("seq=5", "seq=+5"),
            ok.split_once(" error_flag").unwrap().0.to_owned(),
            ok.trim_end_matches("false").to_owned(),
            format!("{ok} error=0"),
            format!("[ERROR] {ok}"),
            format!("{ok} PANIC"),
            format!("{ok} PAGE FAULT"),
            "[ORCH][SPAWN] resp push phase=error err=ConsumerStalled".to_owned(),
            "error_flag=0".to_owned(),
        ];
        for line in &bad {
            lines.push_str("\r\n");
            lines.push_str(line);
        }
        std::fs::write(&path, lines).unwrap();
        let critical = super::collect_critical_lines(&path).unwrap();
        assert_eq!(critical.len(), bad.len());
        for (idx, (message, row)) in critical.iter().zip(bad).enumerate() {
            assert_eq!(message, &format!("{}:{}: {row}", path.display(), idx + 5));
        }
    }

    #[test]
    fn benign_error_counter_only_accepts_zero_counter() {
        assert!(is_benign_error_counter_line(
            "[STORAGELOG] event=identify_counters error=0 retries=8"
        ));
        assert!(!is_benign_error_counter_line("[ERROR] error=0"));
    }

    #[test]
    fn benign_failed_line_allows_zero_failures_only() {
        assert!(is_benign_failed_line("failed=0 retries=10"));
        assert!(!is_benign_failed_line(
            "[FS][ERR] blockdev read_into failed err=NotFound"
        ));
    }

    #[test]
    fn benign_error_line_allows_notfound_wait_completion() {
        assert!(is_benign_error_line(
            "[STORAGELOG][component=displayos] event=wait_completion_err error=NotFound"
        ));
        assert!(is_benign_error_line(
            "[FS][ERR] blockdev read_into failed offset=0x0 len=4096 err=WouldBlock"
        ));
    }
}
