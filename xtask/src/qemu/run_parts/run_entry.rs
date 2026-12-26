pub struct RunQemuInput<'a> {
    pub release: bool,
    pub serial_input: bool,
    pub smp: Option<u8>,
    pub qemu_debug: bool,
    pub virtio_blk: Option<storage::VirtioBlkConfig>,
    pub run_opts: &'a RunOptions,
    pub extra_qemu_args: &'a [String],
    pub timed_actions: Vec<TimedAction>,
    pub(crate) exact_primary_serial_runtime: Option<Arc<ExactPrimarySerialRuntimeV1>>,
}

pub fn run_qemu(input: RunQemuInput<'_>) -> Result<QemuRunOutcome> {
    let child_lifecycle_observation = Arc::new(QemuChildLifecycleObservation::default());
    run_qemu_with_shared_lifecycle_observation(input, child_lifecycle_observation)
}

pub(crate) fn run_qemu_with_shared_lifecycle_observation(
    input: RunQemuInput<'_>,
    child_lifecycle_observation: Arc<QemuChildLifecycleObservation>,
) -> Result<QemuRunOutcome> {
    child_lifecycle_observation.mark_run_attempted();
    let result = run_qemu_with_lifecycle_observation(input, child_lifecycle_observation.clone());
    match result {
        Ok(outcome) => Ok(outcome),
        Err(error) if error.downcast_ref::<QemuRunLifecycleFailure>().is_some() => Err(error),
        Err(error) => {
            let (qemu_child_spawned, qemu_child_terminal_observed) =
                child_lifecycle_observation.snapshot();
            Err(anyhow::Error::new(QemuRunLifecycleFailure::new(
                error,
                qemu_child_spawned,
                qemu_child_terminal_observed,
            )))
        }
    }
}

fn run_qemu_with_lifecycle_observation(
    input: RunQemuInput<'_>,
    child_lifecycle_observation: Arc<QemuChildLifecycleObservation>,
) -> Result<QemuRunOutcome> {
    let RunQemuInput {
        release,
        serial_input,
        smp,
        qemu_debug,
        virtio_blk,
        run_opts,
        extra_qemu_args,
        timed_actions,
        exact_primary_serial_runtime,
    } = input;
    let _exact_primary_serial_runtime_guard = exact_primary_serial_runtime
        .as_ref()
        .cloned()
        .map(exact_serial_chardev::ExactPrimarySerialRuntimeRunGuardV1::new);
    let serial_input = serial_input || run_opts.serial_pipe_path.is_some();
    let network_plan = qemu_network_plan(run_opts, extra_qemu_args)?;
    if matches!(run_opts.arch, TargetArch::Aarch64) {
        return run_qemu_aarch64(
            release,
            smp,
            virtio_blk,
            run_opts,
            &network_plan,
            extra_qemu_args,
            serial_input,
            timed_actions,
            exact_primary_serial_runtime,
            child_lifecycle_observation,
        );
    }

    if exact_primary_serial_runtime.is_some() {
        bail!("EXACT_PRIMARY_SERIAL_AARCH64_ONLY");
    }

    println!("🚀 QEMUでカーネルを起動しています...");
    print_displayos_features_banner();
    let serial_paths = prepare_serial_log_paths("qemu-x86_64");
    let serial_log_path = serial_paths.active.clone();

    let _build_type = if release { "release" } else { "debug" };
    let uefi_img = out_paths::out_uefi_path(run_opts.arch);
    ensure_fresh_uefi_image(run_opts.arch, release)?;

    println!("イメージファイルのパス: {}", uefi_img.display());

    // format!の結果を先に変数に格納
    let ovmf_code_arg = "if=pflash,format=raw,readonly=on,file=ovmf/OVMF_CODE.fd".to_string();
    let ovmf_vars_arg = "if=pflash,format=raw,file=ovmf/OVMF_VARS.fd".to_string();
    let _uefi_img_arg = format!("format=raw,snapshot=on,file={}", uefi_img.display());

    let qemu_cmd = run_opts
        .qemu_binary
        .clone()
        .unwrap_or_else(|| run_opts.arch.qemu_binary_default().to_string());

    let mut qemu_args: Vec<String> = Vec::new();
    let mut serial_capture: Option<SerialCaptureGuard> = None;
    let fifo_log_handle = run_opts.serial_fifo_log.clone();
    {
        let mut guard = fifo_log_handle.lock().unwrap();
        guard.take();
    }
    qemu_args.extend(["-m", DEFAULT_QEMU_MEMORY].iter().map(|s| s.to_string()));
    if let Some(n) = resolve_smp_value(smp) {
        qemu_args.push("-smp".into());
        qemu_args.push(format!("{}", n));
    }
    qemu_args.extend(
        ["-drive", &ovmf_code_arg, "-drive", &ovmf_vars_arg]
            .iter()
            .map(|s| s.to_string()),
    );

    // ブートディスクを virtio-blk で明示し、bootindex=0 を付与して EFI Shell 落ちを防ぐ
    let boot_drive_id = "bootimg";
    qemu_args.push("-drive".to_string());
    qemu_args.push(format!(
        "if=none,id={},format=raw,file={}",
        boot_drive_id,
        uefi_img.display()
    ));
    qemu_args.push("-device".to_string());
    qemu_args.push(format!(
        "virtio-blk-pci,drive={},bootindex=0",
        boot_drive_id
    ));

    if let Some(cfg) = virtio_blk.as_ref() {
        if let Some(image) = &cfg.image {
            if !image.exists() {
                bail!("virtio-blk image {} が見つかりません", image.display());
            }
            println!("🧊 virtio-blk をアタッチ: {}", image.display());
        }
        if let Some(extra) = cfg.extra.as_ref() {
            if !extra.trim().is_empty() {
                println!("   追加デバイスオプション: {}", extra);
            }
        }
        storage::apply_virtio_blk_args(cfg, &mut qemu_args, run_opts.arch);
    }

    qemu_args.extend(network_plan.no_nic_args().iter().map(|arg| arg.to_string()));
    if network_plan.managed_netdev {
        let mut netdev = network_plan.user_netdev();
        netdev.push_str(&network_plan.hostfwd_options());
        qemu_args.push("-netdev".to_string());
        qemu_args.push(netdev);
        if let Some(dump) = run_opts.net_dump.as_ref() {
            qemu_args.push("-object".to_string());
            qemu_args.push(format!(
                "filter-dump,id=net0dump,netdev=net0,file={}",
                dump.display()
            ));
        }
        qemu_args.push("-device".to_string());
        let iommu_on = extra_qemu_args
            .iter()
            .any(|s| s.contains("virtio-iommu-pci"))
            || qemu_args.iter().any(|s| s.contains("virtio-iommu-pci"));
        let mut dev = "virtio-net-pci,netdev=net0".to_string();
        if iommu_on {
            dev.push_str(",iommu_platform=on,disable-legacy=on");
        }
        qemu_args.push(dev);
    }

    // Phase 0.5: if gen/spec_hash.hex exists, inject it via fw_cfg to enable kernel SPEC_HASH enforcement.
    if !has_spec_hash_fw_cfg_arg(&qemu_args) && !has_spec_hash_fw_cfg_arg(extra_qemu_args) {
        let spec_path = PathBuf::from("gen/spec_hash.hex");
        if spec_path.exists() {
            let spec_hex = fs::read_to_string(&spec_path)
                .ok()
                .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
                .filter(|s| !s.is_empty());
            if let Some(hex) = spec_hex {
                println!("🔒 SPEC_HASH: fw_cfg opt/kagiroi/spec_hash (string) enabled");
                qemu_args.push("-fw_cfg".to_string());
                qemu_args.push(format!("name=opt/kagiroi/spec_hash,string={}", hex));
            }
        }
    }
    inject_unix_epoch_seconds_fw_cfg_arg(&mut qemu_args, extra_qemu_args);

    if !extra_qemu_args.is_empty() {
        println!("🧪 追加QEMU引数: {}", extra_qemu_args.join(" "));
        qemu_args.extend(extra_qemu_args.iter().cloned());
    }

    // Acceleration (auto: hvf/kvm/whpx). Can be overridden via KAGIROI_QEMU_ACCEL / KAGIROI_QEMU_CPU.
    let host_os = std::env::consts::OS;
    apply_qemu_accel_args(&mut qemu_args, extra_qemu_args, host_os, &qemu_cmd);

    // VGA type from env set by caller (stored at process env)
    if auto_virtio_input_enabled(host_os) {
        if virtio_kbd_enabled() {
            ensure_virtio_keyboard_arg(&mut qemu_args, "auto-virtio-input");
        }
        if virtio_pointer_enabled() {
            ensure_virtio_mouse_arg(&mut qemu_args, "auto-virtio-input");
        }
    }
    let virtio_input_active =
        has_virtio_pointer_arg(&qemu_args) || has_virtio_keyboard_arg(&qemu_args);
    let edid_on = qemu_edid_enabled(host_os);
    if !edid_on {
        println!("🧪 EDID を無効化します (KAGIROI_QEMU_EDID=on で有効化)");
    }
    let edid = if edid_on { "on" } else { "off" };
    let default_vga = || {
        if host_os == "macos" {
            match run_opts.arch {
                TargetArch::X86_64 => "virtio".to_string(),
                TargetArch::Aarch64 => "none".to_string(),
            }
        } else {
            "virtio".to_string()
        }
    };
    let vga = std::env::var("KAGIROI_QEMU_VGA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(|v| if v == "auto" { default_vga() } else { v })
        .unwrap_or_else(default_vga);
    let fb_w_opt = std::env::var("KAGIROI_FB_MIN_W")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    let fb_h_opt = std::env::var("KAGIROI_FB_MIN_H")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());

    let fb_w_val = fb_w_opt.unwrap_or(libos_common::display_size::DisplaySize::DEFAULT.width);
    let fb_h_val = fb_h_opt.unwrap_or(libos_common::display_size::DisplaySize::DEFAULT.height);

    let use_headless = run_opts.headless && !serial_input;
    let use_gui = !run_opts.headless;

    if host_os == "macos" && use_gui {
        let target_w = fb_w_val;
        let target_h = fb_h_val;
        let auto_click = std::env::var("KAGIROI_QEMU_AUTO_CLICK")
            .ok()
            .map(|v| {
                let val = v.trim().to_ascii_lowercase();
                !(val == "0" || val == "off" || val == "false")
            })
            .unwrap_or(true);
        let click_x = 100 + (target_w / 2);
        let click_y = 80 + (target_h / 2);
        let qemu_process_name = qemu_cmd.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(600));
            let script = format!(
                r#"tell application "System Events"
    repeat 50 times
        set targetProc to missing value
        try
            set targetProc to first process whose name contains "{qemu_process_name}"
        end try
        if targetProc is missing value then
            try
                set targetProc to first process whose name contains "QEMU"
            end try
        end if
        if targetProc is not missing value then
            tell targetProc
                try
                    set frontmost to true
                    set size of window 1 to {{{{ {}, {} }}}}
                    set position of window 1 to {{100, 80}}
                    delay 0.1
                    if {} then
                        try
                            click at {{{}, {}}}
                        end try
                    end if
                end try
            end tell
            exit repeat
        end if
        delay 0.1
    end repeat
end tell"#,
                target_w, target_h, auto_click as u8, click_x, click_y
            );
            match Command::new("osascript").arg("-e").arg(script).status() {
                Ok(status) if !status.success() => {
                    println!(
                        "⚠️ macOS のウィンドウ自動前面化/クリックに失敗しました (osascript status={}). Accessibility を有効にするか、このメッセージを無視して手動で操作してください。",
                        status.code().unwrap_or(-1)
                    );
                }
                Err(err) => {
                    println!(
                        "⚠️ macOS のウィンドウ自動前面化/クリック呼び出しに失敗しました: {}",
                        err
                    );
                }
                _ => {}
            }
        });
    }

    if serial_input {
        if let Some(pipe_path) = run_opts.serial_pipe_path.as_ref() {
            let resolved_path = if pipe_path.is_absolute() {
                pipe_path.clone()
            } else {
                std::env::current_dir()?.join(pipe_path)
            };
            if let Some(parent) = resolved_path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!(
                        "serial pipe 用ディレクトリの作成に失敗しました: {}",
                        parent.display()
                    )
                })?;
            }
            for suffix in ["in", "out"] {
                let mut candidate = resolved_path.clone();
                candidate.set_extension(suffix);
                if candidate.exists() {
                    let _ = fs::remove_file(&candidate);
                }
                #[cfg(unix)]
                {
                    let c_path = CString::new(candidate.as_os_str().as_bytes())
                        .expect("serial pipe path to CString");
                    let ret = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
                    if ret != 0 {
                        let err = io::Error::last_os_error();
                        println!(
                            "⚠️ serial pipe mkfifo 失敗 ({}): {}",
                            candidate.display(),
                            err
                        );
                    }
                }
            }
            let mut out_path = resolved_path.clone();
            out_path.set_extension("out");
            let log_path = serial_log_path.clone();
            let fifo_dump_path = {
                let log_dir = ensure_log_dir();
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_else(|_| Duration::from_secs(0))
                    .as_micros();
                log_dir.join(format!("serial.fifo-{}-{ts}.log", std::process::id()))
            };
            {
                let mut guard = fifo_log_handle.lock().unwrap();
                *guard = Some(fifo_dump_path.clone());
            }
            serial_capture = Some(start_serial_capture(
                out_path,
                log_path,
                fifo_dump_path.clone(),
            )?);
            let chardev_arg = format!(
                "pipe,id={},path={}",
                SERIAL_RINGBUF_ID,
                resolved_path.display()
            );
            qemu_args.extend(["-chardev", &chardev_arg].iter().map(|s| s.to_string()));
            qemu_args.extend(
                ["-serial", &format!("chardev:{}", SERIAL_RINGBUF_ID)]
                    .iter()
                    .map(|s| s.to_string()),
            );
        } else {
            let ringbuf_arg = format!(
                "ringbuf,id={},size={},logfile={}",
                SERIAL_RINGBUF_ID,
                SERIAL_RINGBUF_SIZE,
                serial_log_path.display()
            );
            let serial_arg = format!("chardev:{}", SERIAL_RINGBUF_ID);
            qemu_args.extend(["-chardev", &ringbuf_arg].iter().map(|s| s.to_string()));
            qemu_args.extend(["-serial", &serial_arg].iter().map(|s| s.to_string()));
        }

        if run_opts.headless {
            // headless でも VGA/virtio-vga の選択を反映させる（GPU bringup を安定に検証するため）
            match vga.as_str() {
                "virtio" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push(format!(
                        "virtio-vga,id=video0,edid={},xres={},yres={}",
                        edid, fb_w_val, fb_h_val
                    ));
                }
                "std" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push(format!(
                        "VGA,id=video0,edid={},xres={},yres={}",
                        edid, fb_w_val, fb_h_val
                    ));
                }
                "ramfb" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push("ramfb,id=video0".to_string());
                }
                "bochs" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push(format!(
                        "bochs-display,id=video0,xres={},yres={}",
                        fb_w_val, fb_h_val
                    ));
                }
                other => {
                    qemu_args.push("-vga".into());
                    qemu_args.push(other.to_string());
                }
            }
            qemu_args.push("-nographic".into());
        } else {
            // GUI を使いつつ、serial pipe/ringbuf で入力も受ける。
            // NOTE: -nographic を付けると表示が消えるため、headless のときだけ使用する。
            let usb_input = auto_usb_input_enabled(host_os, virtio_input_active);
            let usb_kbd = usb_kbd_enabled(usb_input);
            let usb_ptr = usb_ptr_enabled(usb_input);
            let usb_any = usb_kbd || usb_ptr;
            let display_backend = if let Ok(override_disp) =
                std::env::var("KAGIROI_SCREENDUMP_DISPLAY")
            {
                let trimmed = override_disp.trim();
                if !trimmed.is_empty() {
                    println!(
                        "🖼️ screendump display override via KAGIROI_SCREENDUMP_DISPLAY={}",
                        trimmed
                    );
                    vnc_on_this_computer(trimmed)
                } else if host_os == "macos" {
                    let default_full_grab =
                        default_full_grab(host_os, virtio_input_active, usb_any);
                    cocoa_display_arg_with_gl(default_full_grab, run_opts.screendump_active)
                } else {
                    "sdl,gl=off".to_string()
                }
            } else if host_os == "macos" {
                let default_full_grab = default_full_grab(host_os, virtio_input_active, usb_any);
                cocoa_display_arg_with_gl(default_full_grab, run_opts.screendump_active)
            } else {
                "sdl,gl=off".to_string()
            };
            qemu_args.extend(["-display", &display_backend].iter().map(|s| s.to_string()));

            match vga.as_str() {
                "virtio" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push(format!(
                        "virtio-vga,id=video0,edid={},xres={},yres={}",
                        edid, fb_w_val, fb_h_val
                    ));
                }
                "std" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push(format!(
                        "VGA,id=video0,edid={},xres={},yres={}",
                        edid, fb_w_val, fb_h_val
                    ));
                }
                "ramfb" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push("ramfb,id=video0".to_string());
                }
                "bochs" => {
                    qemu_args.push("-vga".into());
                    qemu_args.push("none".into());
                    qemu_args.push("-device".into());
                    qemu_args.push(format!(
                        "bochs-display,id=video0,xres={},yres={}",
                        fb_w_val, fb_h_val
                    ));
                }
                other => {
                    qemu_args.push("-vga".into());
                    qemu_args.push(other.to_string());
                }
            }

            // 入力デバイス: PS/2 + USB + virtio を環境で切替。
            let force_ps2 = std::env::var("KAGIROI_FORCE_PS2")
                .ok()
                .map(|v| {
                    let v = v.trim().to_ascii_lowercase();
                    v == "1" || v == "on" || v == "true" || v == "yes"
                })
                .unwrap_or(false);
            if force_ps2 {
                qemu_args.push("-device".into());
                qemu_args.push("i8042".into());
                println!("🧪 ps/2 input forced via KAGIROI_FORCE_PS2=1 (i8042)");
            }
            if usb_any {
                qemu_args.push("-usb".into());
                if usb_ptr {
                    qemu_args.extend(
                        ["-device", "usb-tablet,id=usbptr0"]
                            .iter()
                            .map(|s| s.to_string()),
                    );
                }
                if usb_kbd {
                    qemu_args.extend(
                        ["-device", "usb-kbd,id=usbkbd0"]
                            .iter()
                            .map(|s| s.to_string()),
                    );
                }
                if virtio_input_active {
                    println!(
                        "🧪 usb input enabled (kbd={} ptr={}, virtio-input と併用)",
                        usb_kbd as u8, usb_ptr as u8
                    );
                } else {
                    println!(
                        "🧪 usb input enabled (kbd={} ptr={})",
                        usb_kbd as u8, usb_ptr as u8
                    );
                }
            } else {
                println!(
                    "🧪 USB 入力を無効化します (KAGIROI_USB_INPUT/KAGIROI_USB_KBD/KAGIROI_USB_PTR で有効)"
                );
            }
        }
    } else if use_headless {
        qemu_args.extend(["-display", "none"].iter().map(|s| s.to_string()));
        if !serial_input {
            qemu_args.extend(
                ["-serial", &format!("file:{}", serial_log_path.display())]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
    } else {
        let usb_input = auto_usb_input_enabled(host_os, virtio_input_active);
        let usb_kbd = usb_kbd_enabled(usb_input);
        let usb_ptr = usb_ptr_enabled(usb_input);
        let usb_any = usb_kbd || usb_ptr;
        let display_backend = if let Ok(override_disp) = std::env::var("KAGIROI_SCREENDUMP_DISPLAY")
        {
            let trimmed = override_disp.trim();
            if !trimmed.is_empty() {
                println!(
                    "🖼️ screendump display override via KAGIROI_SCREENDUMP_DISPLAY={}",
                    trimmed
                );
                vnc_on_this_computer(trimmed)
            } else if host_os == "macos" {
                let default_full_grab = default_full_grab(host_os, virtio_input_active, usb_any);
                cocoa_display_arg_with_gl(default_full_grab, run_opts.screendump_active)
            } else {
                "sdl,gl=off".to_string()
            }
        } else {
            // mac では操作無し: cocoa (デフォルト) を使用
            if host_os == "macos" {
                let default_full_grab = default_full_grab(host_os, virtio_input_active, usb_any);
                cocoa_display_arg_with_gl(default_full_grab, run_opts.screendump_active)
            } else {
                "sdl,gl=off".to_string()
            }
        };
        qemu_args.extend(["-display", &display_backend].iter().map(|s| s.to_string()));
        // VGA: prefer virtio-vga with explicit xres/yres when requested; fallback to -vga <type>
        match vga.as_str() {
            "virtio" => {
                qemu_args.push("-vga".into());
                qemu_args.push("none".into());
                qemu_args.push("-device".into());
                qemu_args.push(format!(
                    "virtio-vga,id=video0,edid={},xres={},yres={}",
                    edid, fb_w_val, fb_h_val
                ));
            }
            "std" => {
                qemu_args.push("-vga".into());
                qemu_args.push("none".into());
                qemu_args.push("-device".into());
                qemu_args.push(format!(
                    "VGA,id=video0,edid={},xres={},yres={}",
                    edid, fb_w_val, fb_h_val
                ));
            }
            "ramfb" => {
                qemu_args.push("-vga".into());
                qemu_args.push("none".into());
                qemu_args.push("-device".into());
                qemu_args.push("ramfb,id=video0".to_string());
            }
            "bochs" => {
                qemu_args.push("-vga".into());
                qemu_args.push("none".into());
                qemu_args.push("-device".into());
                qemu_args.push(format!(
                    "bochs-display,id=video0,xres={},yres={}",
                    fb_w_val, fb_h_val
                ));
            }
            other => {
                qemu_args.push("-vga".into());
                qemu_args.push(other.to_string());
            }
        }
        // Always request 1024x768 window as a baseline unless user provided overrides
        if !serial_input {
            // シリアルはファイルへ
            qemu_args.extend(
                ["-serial", &format!("file:{}", serial_log_path.display())]
                    .iter()
                    .map(|s| s.to_string()),
            );
        }
        let force_ps2 = std::env::var("KAGIROI_FORCE_PS2")
            .ok()
            .map(|v| {
                let v = v.trim().to_ascii_lowercase();
                v == "1" || v == "on" || v == "true" || v == "yes"
            })
            .unwrap_or(false);
        if force_ps2 {
            qemu_args.push("-device".into());
            qemu_args.push("i8042".into());
            println!("🧪 ps/2 input forced via KAGIROI_FORCE_PS2=1 (i8042)");
        }
        if usb_any {
            qemu_args.push("-usb".into());
            if usb_ptr {
                qemu_args.extend(
                    ["-device", "usb-tablet,id=usbptr0"]
                        .iter()
                        .map(|s| s.to_string()),
                );
            }
            if usb_kbd {
                qemu_args.extend(
                    ["-device", "usb-kbd,id=usbkbd0"]
                        .iter()
                        .map(|s| s.to_string()),
                );
            }
            if virtio_input_active {
                println!(
                    "🧪 usb input enabled (kbd={} ptr={}, virtio-input と併用)",
                    usb_kbd as u8, usb_ptr as u8
                );
            } else {
                println!(
                    "🧪 usb input enabled (kbd={} ptr={})",
                    usb_kbd as u8, usb_ptr as u8
                );
            }
        } else {
            println!(
                "🧪 USB 入力を無効化します (KAGIROI_USB_INPUT/KAGIROI_USB_KBD/KAGIROI_USB_PTR で有効)"
            );
        }
    }
    // 反復実行デフォルトは高速化のためログ最小
    qemu_args.push("-no-reboot".into());
    if qemu_debug {
        let qemu_log = ensure_log_dir().join("qemu.log");
        qemu_args.extend(
            [
                "-d",
                "int,cpu_reset",
                "-D",
                qemu_log.to_str().unwrap_or("out/logs/qemu.log"),
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }

    #[cfg(unix)]
    let private_channels = desktop_channels::PrivateChannels::new()?;
    #[cfg(not(unix))]
    bail!("PRIVATE_QMP_UNSUPPORTED_HOST");
    #[cfg(unix)]
    {
        qemu_args.extend(private_channels.qmp_args());
        println!("🧭 QMP: この起動のプロセスだけが持つ接続（ポートもファイルもありません）");
    }

    println!("QEMU command: {qemu_cmd} {}", qemu_args.join(" "));

    if let Some(log_dir) = serial_log_path.parent() {
        let ts_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let meta = RunMeta {
            run_id: format!("{:?}-{}", run_opts.arch, ts_unix_ms),
            boot_id: format!("boot-{:?}-{}", run_opts.arch, ts_unix_ms),
            git_commit: git_commit_head(),
            ts_unix_ms,
            arch: format!("{:?}", run_opts.arch),
            qemu_binary: qemu_cmd.clone(),
            qemu_args: qemu_args.clone(),
            serial_log: serial_log_path.display().to_string(),
        };
        write_run_meta(log_dir, &meta);
    }

    if serial_input {
        println!(
            "💡 シリアル入力モード（ringbuf）: QMP 経由で ringbuf-read/write を利用して入出力を制御します。"
        );
    } else if use_headless {
        println!(
            "💡 ヘッドレスモード: -display none で起動しています。表示は {} を参照してください。",
            serial_log_path.display()
        );
    } else {
        let display_note = if host_os == "macos" {
            "Cocoa (macOS)"
        } else {
            "SDL"
        };
        println!(
            "💡 {} 入力モード: QEMUウィンドウが開きます。キーボード入力はそのウィンドウで行ってください。",
            display_note
        );
        println!("💡 IRQ1（PS/2キーボード）経由でキー入力を受け付けます。");
        println!(
            "💡 シリアル出力は {} に保存されます（serial.log はリンク）。",
            serial_log_path.display()
        );
    }

    let start = Instant::now();
    let mut qemu_command = Command::new(qemu_cmd.as_str());
    qemu_command.args(&qemu_args);
    #[cfg(unix)]
    let private_qmp_host = private_channels.bind_to_command(&mut qemu_command);
    let stderr = if let Some(path) = run_opts.qemu_stderr_log.as_ref() {
        Some(Stdio::from(
            std::fs::File::create(path).context("stderr log file create failed")?,
        ))
    } else {
        None
    };
    qemu_command.stdout(Stdio::inherit());
    qemu_command.stderr(stderr.unwrap_or_else(Stdio::inherit));
    let mut child = qemu_child::QemuChildCommand::new(qemu_command)
        .with_lifecycle_observation(child_lifecycle_observation)
        .spawn()
        .context("QEMUの起動に失敗しました")?;

    #[cfg(not(unix))]
    let mut qmp_connection = None;
    #[cfg(unix)]
    let mut qmp_connection = match QmpConnection::from_connected_unix_with_timeout_and_tick(
        private_qmp_host,
        qmp_establish_timeout_for_args(&qemu_args),
        || match child.try_wait()? {
            Some(status) => bail!("QEMU exited before QMP was ready: {status}"),
            None => Ok(()),
        },
    ) {
        Ok(conn) => {
            println!("🔌 QMP 接続を確立しました");
            Some(conn)
        }
        Err(err) => {
            println!("⚠️ QMP 接続を確立できませんでした: {err}");
            None
        }
    };

    let mut observed_qmp_events: Vec<String> = Vec::new();
    let mut stdin_rx: Option<mpsc::Receiver<String>> = None;
    if stdin_bridge_enabled(host_os, use_gui) {
        println!("⌨️ stdin bridge: 標準入力を QMP 経由で送信します (終了: Ctrl+D)");
        let (tx, rx) = mpsc::channel::<String>();
        stdin_rx = Some(rx);
        std::thread::spawn(move || {
            let mut buf = String::new();
            let stdin = std::io::stdin();
            loop {
                buf.clear();
                if stdin.read_line(&mut buf).is_err() {
                    break;
                }
                if buf.is_empty() {
                    break;
                }
                if tx.send(buf.clone()).is_err() {
                    break;
                }
            }
        });
    }
    let mut timed_state = TimedActionState::new(timed_actions);
    if let Err(err) = timed_state.run_initial(&mut qmp_connection) {
        stop_qemu_with_reason(
            &mut child,
            &mut qmp_connection,
            "fatal-timed-action-initial",
        )?;
        return Err(err);
    }
    if run_opts.qmp_event_log {
        match qmp_connection.as_mut() {
            Some(conn) => match conn.query_status() {
                Ok(status) => {
                    if let Some(ret) = status.get("return") {
                        let state = ret
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown");
                        let running = ret
                            .get("running")
                            .and_then(|v| v.as_bool())
                            .map(|b| b.to_string())
                            .unwrap_or_else(|| "unknown".to_string());
                        println!("📡 QMP 初期状態: status={state}, running={running}");
                    } else {
                        println!("📡 QMP 初期状態を取得できましたが解析できません: {status}");
                    }
                }
                Err(err) => {
                    println!("⚠️ QMP 初期状態の取得に失敗しました: {err}");
                }
            },
            None => println!("⚠️ QMPイベント表示を要求されましたが接続が確立できませんでした"),
        }
    }

    let mut timed_out = false;
    let mut exit_status: Option<ExitStatus> = None;

    let describe_event = |value: &Value| -> String {
        let name = value
            .get("event")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let details = value.get("data");
        if let Some(data) = details {
            if data.is_null() {
                name.to_string()
            } else {
                format!("{name} {data}")
            }
        } else {
            name.to_string()
        }
    };

    if let Some(timeout) = run_opts.timeout {
        let deadline = timeout;
        println!("[TIMEOUT] watchdog armed: {}s", deadline.as_secs());
        let mut last_elapsed_log = Duration::from_secs(0);
        loop {
            if run_opts.qmp_event_log {
                let mut disconnect = false;
                if let Some(conn) = qmp_connection.as_mut() {
                    match conn.drain_events() {
                        Ok(events) => {
                            for event in events {
                                let summary = describe_event(&event);
                                println!("📡 QMP event: {summary}");
                                observed_qmp_events.push(summary);
                            }
                        }
                        Err(err) => {
                            println!("⚠️ QMP イベント監視でエラーが発生しました: {err}");
                            disconnect = true;
                        }
                    }
                }
                if disconnect {
                    qmp_connection = None;
                }
            }

            if let Some(status) = child.try_wait().context("QEMUの終了待ちに失敗しました")?
            {
                exit_status = Some(status);
                break;
            }

            if let Some(rx) = stdin_rx.as_ref() {
                while let Ok(line) = rx.try_recv() {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(conn) = qmp_connection.as_mut() {
                        match conn.send_line_qcode(trimmed) {
                            Ok(()) => println!("⌨️ stdin->QMP: {}", trimmed),
                            Err(err) => println!("⚠️ stdin->QMP 送信失敗 ({err})"),
                        }
                    } else {
                        println!("⚠️ stdin->QMP: 接続が無いため送信できません: {}", trimmed);
                    }
                }
            }

            let elapsed = start.elapsed();
            if let Err(err) = timed_state.run_due(elapsed, &mut qmp_connection) {
                stop_qemu_with_reason(&mut child, &mut qmp_connection, "fatal-timed-action")?;
                return Err(err);
            }
            if elapsed.saturating_sub(last_elapsed_log).as_secs() >= 5 {
                println!(
                    "[TIMEOUT] elapsed={}s (deadline {}s)",
                    elapsed.as_secs(),
                    deadline.as_secs()
                );
                last_elapsed_log = elapsed;
            }

            if elapsed >= deadline {
                timed_out = true;
                println!(
                    "⏱️ QEMU をタイムアウト({}秒)で停止します...",
                    deadline.as_secs()
                );
                if let Some(conn) = qmp_connection.as_mut() {
                    match conn.send_quit() {
                        Ok(()) => {
                            println!("🛎️ QMP quit を送信しました");
                            let grace_deadline = Instant::now() + Duration::from_secs(3);
                            loop {
                                if let Some(status) =
                                    child.try_wait().context("QEMUの終了待ちに失敗しました")?
                                {
                                    exit_status = Some(status);
                                    break;
                                }
                                if let Err(err) =
                                    timed_state.run_due(start.elapsed(), &mut qmp_connection)
                                {
                                    stop_qemu_with_reason(
                                        &mut child,
                                        &mut qmp_connection,
                                        "fatal-timed-action-during-quit",
                                    )?;
                                    return Err(err);
                                }
                                if Instant::now() >= grace_deadline {
                                    println!("⚠️ QMP quit 応答が間に合いませんでした");
                                    break;
                                }
                                if run_opts.qmp_event_log {
                                    if let Some(conn) = qmp_connection.as_mut() {
                                        match conn.drain_events() {
                                            Ok(events) => {
                                                for event in events {
                                                    let summary = describe_event(&event);
                                                    println!("📡 QMP event: {summary}");
                                                    observed_qmp_events.push(summary);
                                                }
                                            }
                                            Err(err) => {
                                                println!(
                                                    "⚠️ QMP イベント監視でエラーが発生しました: {err}"
                                                );
                                                qmp_connection = None;
                                                break;
                                            }
                                        }
                                    }
                                }
                                std::thread::sleep(Duration::from_millis(100));
                            }
                        }
                        Err(err) => {
                            println!("⚠️ QMP quit の送信に失敗しました: {err}");
                        }
                    }
                }

                if exit_status.is_none() {
                    println!("🛑 QMP で停止できなかったため kill() にフォールバックします");
                    match child.terminate_and_wait_bounded(Duration::from_secs(3)) {
                        Ok(status) => exit_status = status,
                        Err(err) => {
                            println!("⚠️ QEMU kill 後の bounded wait に失敗しました: {err}")
                        }
                    }
                }
                break;
            }

            std::thread::sleep(Duration::from_millis(100));
        }
    } else {
        loop {
            if run_opts.qmp_event_log {
                let mut disconnect = false;
                if let Some(conn) = qmp_connection.as_mut() {
                    match conn.drain_events() {
                        Ok(events) => {
                            for event in events {
                                let summary = describe_event(&event);
                                println!("📡 QMP event: {summary}");
                                observed_qmp_events.push(summary);
                            }
                        }
                        Err(err) => {
                            println!("⚠️ QMP イベント監視でエラーが発生しました: {err}");
                            disconnect = true;
                        }
                    }
                }
                if disconnect {
                    qmp_connection = None;
                }
            }

            if let Some(status) = child.try_wait().context("QEMUの終了待ちに失敗しました")?
            {
                exit_status = Some(status);
                break;
            }

            let elapsed = start.elapsed();
            if let Err(err) = timed_state.run_due(elapsed, &mut qmp_connection) {
                stop_qemu_with_reason(&mut child, &mut qmp_connection, "fatal-timed-action")?;
                return Err(err);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    if run_opts.qmp_event_log {
        if !observed_qmp_events.is_empty() {
            println!("📋 QMP イベントサマリ ({}件):", observed_qmp_events.len());
            for event in &observed_qmp_events {
                println!("   - {event}");
            }
        }
        if !timed_out {
            if let Some(conn) = qmp_connection.as_mut() {
                match conn.query_status() {
                    Ok(status) => {
                        if let Some(ret) = status.get("return") {
                            let state = ret
                                .get("status")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown");
                            let running = ret
                                .get("running")
                                .and_then(|v| v.as_bool())
                                .map(|b| b.to_string())
                                .unwrap_or_else(|| "unknown".to_string());
                            println!("📡 QMP 終了状態: status={state}, running={running}");
                        } else {
                            println!("⚠️ QMP 終了状態を解釈できません: {status}");
                        }
                    }
                    Err(err) => {
                        println!("⚠️ QMP 終了状態の取得に失敗しました: {err}");
                    }
                }
            }
        }
    }

    if let Some(capture) = serial_capture {
        capture.finish()?;
    }
    let fifo_dump_path = {
        let guard = fifo_log_handle.lock().unwrap();
        guard.clone()
    };
    sanitize_serial_logs(&serial_log_path, fifo_dump_path.as_deref())?;

    let owned_exit_status = child.finish()?;
    if let Some(observed) = exit_status {
        debug_assert_eq!(observed, owned_exit_status);
    }
    if !timed_out && !owned_exit_status.success() {
        anyhow::bail!("QEMUの実行が失敗しました (exit status {owned_exit_status:?})");
    }

    Ok(QemuRunOutcome {
        status: Some(owned_exit_status),
        timed_out,
        duration: start.elapsed(),
        mapped_executable_identity_verified: false,
    })
}
