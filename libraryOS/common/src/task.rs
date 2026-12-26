//! `kagiroi_rt::task` への互換 facade。
//! runtime substrate は `kagiroi_rt` を SSoT とし、`libos_common` 側は段階移行用の再公開だけを担う。

pub use kagiroi_rt::task::*;
