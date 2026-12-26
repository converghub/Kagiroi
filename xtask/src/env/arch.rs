use clap::ValueEnum;

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum, Default)]
pub enum TargetArch {
    #[value(alias = "x86_64", alias = "x86-64")]
    #[default]
    X86_64,
    #[value(alias = "arm64")]
    Aarch64,
}

impl TargetArch {
    pub fn kernel_target(&self) -> &'static str {
        match self {
            TargetArch::X86_64 => "x86_64-unknown-none",
            TargetArch::Aarch64 => "aarch64-unknown-none",
        }
    }

    pub fn user_target(&self) -> &'static str {
        self.kernel_target()
    }

    pub fn host_boot_target(&self) -> Option<&'static str> {
        match self {
            TargetArch::X86_64 => Some(match std::env::consts::OS {
                "linux" => match std::env::consts::ARCH {
                    "aarch64" => "aarch64-unknown-linux-gnu",
                    _ => "x86_64-unknown-linux-gnu",
                },
                "windows" => "x86_64-pc-windows-msvc",
                "macos" => match std::env::consts::ARCH {
                    "aarch64" => "aarch64-apple-darwin",
                    "x86_64" => "x86_64-apple-darwin",
                    _ => "aarch64-apple-darwin",
                },
                _ => "x86_64-unknown-linux-gnu",
            }),
            TargetArch::Aarch64 => None,
        }
    }

    pub fn uefi_filename(&self) -> &'static str {
        match self {
            TargetArch::X86_64 => "uefi.img",
            TargetArch::Aarch64 => "uefi-aarch64.img",
        }
    }

    pub fn qemu_binary_default(&self) -> &'static str {
        match self {
            TargetArch::X86_64 => "qemu-system-x86_64",
            TargetArch::Aarch64 => "qemu-system-aarch64",
        }
    }
}
