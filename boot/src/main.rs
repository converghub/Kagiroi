use anyhow::Result;
use std::process::{Command, Stdio};

fn main() -> Result<()> {
    // ビルドスクリプトから生成されたパスを取得
    let uefi_path = env!("UEFI_PATH");
    let ovmf_code = env!("OVMF_CODE");
    let ovmf_vars = env!("OVMF_VARS");

    println!("QEMUでカーネルを起動します...");
    println!("UEFI image: {}", uefi_path);
    println!("OVMF_CODE: {}", ovmf_code);
    println!("OVMF_VARS: {}", ovmf_vars);

    // QEMUコマンドを構築
    let qemu_args = [
        "-m",
        "1G",
        "-drive",
        &format!("if=pflash,format=raw,readonly=on,file={}", ovmf_code),
        "-drive",
        &format!("if=pflash,format=raw,file={}", ovmf_vars),
        "-drive",
        &format!("format=raw,file={}", uefi_path),
        "-display",
        "gtk,gl=on",
        "-serial",
        "file:serial.log",
        "-d",
        "int,cpu_reset",
        "-D",
        "qemu.log",
        "-no-reboot",
    ];

    println!("QEMU command: qemu-system-x86_64 {}", qemu_args.join(" "));

    // QEMUを起動（出力をキャプチャ）
    let output = Command::new("qemu-system-x86_64")
        .args(&qemu_args)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()?;

    println!("QEMU process finished");

    if !output.status.success() {
        if let Some(code) = output.status.code() {
            anyhow::bail!("QEMUの実行に失敗しました（終了コード: {}）", code);
        } else {
            anyhow::bail!("QEMUの実行に失敗しました（シグナルによる終了）");
        }
    }

    Ok(())
}
