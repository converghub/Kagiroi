pub use abi::capability::ResId;

#[macro_export]
macro_rules! phys_page {
    ($pfn:expr) => {
        $crate::resid::ResId::make(0x0, $pfn)
    };
}

#[macro_export]
macro_rules! io_port {
    ($port:expr, $len:expr) => {
        $crate::resid::ResId::make(0x2, (($len - 1) << 16) | ($port & 0xFFFF))
    };
}

#[macro_export]
macro_rules! irq_line {
    ($irq:expr) => {
        $crate::resid::ResId::make(0x1, ($irq as u32) & 0xFF)
    };
}
