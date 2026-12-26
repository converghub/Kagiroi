use bootloader::{BootConfig, UefiBoot};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn resolve_env_path(project_root: &Path, key: &str) -> Option<PathBuf> {
    let raw = env::var(key).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    Some(if path.is_absolute() {
        path
    } else {
        project_root.join(path)
    })
}

fn resolve_out_dir(project_root: &Path) -> PathBuf {
    resolve_env_path(project_root, "KAGIROI_OUT_DIR").unwrap_or_else(|| project_root.join("out"))
}

fn resolve_cargo_target_dir(project_root: &Path) -> PathBuf {
    resolve_env_path(project_root, "CARGO_TARGET_DIR")
        .or_else(|| resolve_env_path(project_root, "KAGIROI_OUT_DIR").map(|p| p.join("cargo")))
        .unwrap_or_else(|| project_root.join("target"))
}

fn main() {
    for key in [
        "CARGO_TARGET_DIR",
        "KAGIROI_OUT_DIR",
        "PROFILE",
        "KAGIROI_PROFILE_DIR",
        "KAGIROI_RAMDISK_PATH",
        "KAGIROI_FB_MIN_W",
        "KAGIROI_FB_MIN_H",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    // プロジェクトのルートディレクトリを取得
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"));
    let project_root = manifest_dir.parent().unwrap();
    let cargo_target_dir = resolve_cargo_target_dir(project_root);
    let out_dir = resolve_out_dir(project_root);

    // カーネルのパスを構築
    let profile = env::var("KAGIROI_PROFILE_DIR")
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        })
        .or_else(|| env::var("PROFILE").ok())
        .unwrap_or_else(|| "debug".to_string());
    let profile_dir = if profile == "release" {
        "release"
    } else if profile == "dev" {
        "debug"
    } else {
        profile.as_str()
    };
    let kernel_path = cargo_target_dir.join(format!(
        "x86_64-unknown-none/{}/kagiroi_kernel",
        profile_dir
    ));
    eprintln!("[boot] using kernel at: {}", kernel_path.display());

    // カーネルバイナリが存在しない場合は警告を出して終了
    if !kernel_path.exists() {
        eprintln!(
            "[boot] kernel binary not found at: {}",
            kernel_path.display()
        );
        eprintln!(
            "[boot] UEFI image skipped. Build the kernel through the broker with xtask --arch x86_64 first (see docs/ops/runbooks/build-and-run-runbook.md)."
        );

        // 空のUEFIイメージパスを設定（実際には作成しない）
        let uefi_path = out_dir.join("images").join("uefi.img");
        println!("cargo:rustc-env=UEFI_PATH={}", uefi_path.display());

        // OVMFパスの設定
        let ovmf_dir = project_root.join("ovmf");
        println!(
            "cargo:rustc-env=OVMF_CODE={}",
            ovmf_dir.join("OVMF_CODE.fd").display()
        );
        println!(
            "cargo:rustc-env=OVMF_VARS={}",
            ovmf_dir.join("OVMF_VARS.fd").display()
        );

        // 空のQEMUコマンドを設定
        println!("cargo:rustc-env=QEMU_ARGS=");

        // 依存関係トラッキング
        println!("cargo:rerun-if-changed={}", kernel_path.display());
        println!("cargo:rerun-if-changed=build.rs");
        return;
    }

    // カーネルバイナリのメタデータをチェック
    match std::fs::metadata(&kernel_path) {
        Ok(metadata) => {
            if metadata.len() == 0 {
                eprintln!("[boot] kernel binary is empty: {}", kernel_path.display());
                eprintln!("[boot] skipping UEFI image creation.");
                return;
            }
            eprintln!("[boot] kernel binary size: {} bytes", metadata.len());
        }
        Err(e) => {
            eprintln!("[boot] cannot read kernel binary metadata: {}", e);
            eprintln!("[boot] skipping UEFI image creation.");
            return;
        }
    }

    // カーネルのメタデータから設定を読み取る
    let mut boot_config = BootConfig::default();
    // Allow overriding minimum framebuffer size via env (set by xtask --res WxH)
    // Set to 0 or "none" to leave the minimum unset (use firmware default).
    let parse_min = |key: &str, fallback: u32| -> Option<u64> {
        match std::env::var(key) {
            Ok(raw) => {
                let val = raw.trim();
                if val.eq_ignore_ascii_case("none") || val == "0" {
                    None
                } else {
                    val.parse::<u32>().ok().map(|v| v as u64)
                }
            }
            Err(_) => Some(fallback as u64),
        }
    };
    boot_config.frame_buffer.minimum_framebuffer_width = parse_min("KAGIROI_FB_MIN_W", 1024);
    boot_config.frame_buffer.minimum_framebuffer_height = parse_min("KAGIROI_FB_MIN_H", 768);
    //boot_config.map_physical_memory = true;

    // UEFIイメージの生成
    let uefi_path = out_dir.join("images").join("uefi.img");
    if let Some(parent) = uefi_path.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            eprintln!(
                "[boot] failed to create output dir: {} ({})",
                parent.display(),
                err
            );
        }
    }

    // UEFI イメージ作成を試行
    eprintln!("[boot] attempting to create UEFI image...");
    let mut uefi_boot = UefiBoot::new(&kernel_path);
    if let Ok(path) = std::env::var("KAGIROI_RAMDISK_PATH") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            let ramdisk_path = std::path::Path::new(trimmed);
            if ramdisk_path.exists() {
                eprintln!("[boot] using ramdisk: {}", ramdisk_path.display());
                uefi_boot.set_ramdisk(ramdisk_path);
            } else {
                eprintln!("[boot] ramdisk path not found: {}", ramdisk_path.display());
            }
        }
    }
    match uefi_boot
        .set_boot_config(&boot_config)
        .create_disk_image(&uefi_path)
    {
        Ok(_) => {
            eprintln!("[boot] UEFI image created at: {}", uefi_path.display());
        }
        Err(e) => {
            eprintln!("[boot] failed to create UEFI disk image: {}", e);
            eprintln!(
                "[boot] this is normal during setup. The image will be created on the next build run."
            );
        }
    }

    // 環境変数の設定
    println!("cargo:rustc-env=UEFI_PATH={}", uefi_path.display());
    let ovmf_dir = project_root.join("ovmf");
    println!(
        "cargo:rustc-env=OVMF_CODE={}",
        ovmf_dir.join("OVMF_CODE.fd").display()
    );
    println!(
        "cargo:rustc-env=OVMF_VARS={}",
        ovmf_dir.join("OVMF_VARS.fd").display()
    );

    // QEMUコマンド
    let qemu_args = format!(
        "-machine q35 \
        -m 1G \
        -drive if=pflash,format=raw,readonly=on,file={} \
        -drive if=pflash,format=raw,file={} \
        -drive format=raw,file={} \
        -device isa-i8042,kbd-irq=1,kbd-cmdport=0x64,kbd-dataport=0x60 \
        -device ps2-kbd,irq=1 \
        -nographic \
        -serial stdio \
        -d cpu_reset,int,guest_errors,unimp,i8042,ioport,in_asm,pic \
        -D qemu.log \
        -monitor stdio",
        ovmf_dir.join("OVMF_CODE.fd").display(),
        ovmf_dir.join("OVMF_VARS.fd").display(),
        uefi_path.display()
    );
    println!("cargo:rustc-env=QEMU_ARGS={}", qemu_args);

    // カーネルのビルドに必要な依存関係を追跡
    println!("cargo:rerun-if-changed={}", kernel_path.display());
    println!("cargo:rerun-if-changed=build.rs");
}
