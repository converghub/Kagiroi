#[derive(Debug, Clone, Copy)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Debug, Clone, Copy)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
            LogLevel::Fatal => "FATAL",
        }
    }

    pub fn color(&self) -> Color {
        match self {
            LogLevel::Debug => Color {
                r: 255,
                g: 255,
                b: 255,
            }, // 白
            LogLevel::Info => Color { r: 0, g: 255, b: 0 }, // 緑
            LogLevel::Warn => Color {
                r: 255,
                g: 255,
                b: 0,
            }, // 黄
            LogLevel::Error => Color { r: 255, g: 0, b: 0 }, // 赤
            LogLevel::Fatal => Color {
                r: 255,
                g: 0,
                b: 255,
            }, // マゼンタ
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevelFilter {
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
    Off,
}

impl LogLevelFilter {
    pub fn allows(&self, level: LogLevel) -> bool {
        level as u8 >= *self as u8
    }
}
