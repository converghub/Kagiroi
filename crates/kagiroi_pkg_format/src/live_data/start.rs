//! 新しい欄が何から始まるかを、ソースに書く方法。

/// 新しい欄のはじめの値。`live_start!` で作る。
///
/// Mac の道具がデバッグ情報からこの型の静的変数を探し、`value` のバイトを読む。誰も使わない
/// 静的変数なので、区画に名前を付けて、リンカーに残させる。
#[repr(C)]
pub struct LiveStart<Whole: 'static, Value: 'static> {
    pub of: core::marker::PhantomData<fn() -> &'static Whole>,
    /// 空なら、`Whole` の値がどこに現れても `value` から始まる。
    pub field: &'static str,
    pub value: Value,
}

// SAFETY: 値は読まれるだけで、読むのはプログラムではなく Mac の道具。
unsafe impl<Whole, Value> Sync for LiveStart<Whole, Value> {}

/// 動かしたまま入れる版で、新しい欄が何から始まるかを決める。
///
/// `live_start!(Window.pace: f32 = 1.0);` は `Window` に増えた `pace` を 1.0 から、
/// `live_start!(View = View::Desktop);` は新しく現れる `View` の値を `Desktop` から始める。
/// 次に起動し直した後は要らないので、消してよい。
#[macro_export]
macro_rules! live_start {
    ($whole:ident . $field:ident : $value:ty = $start:expr) => {
        const _: () = {
            const _: fn(&$whole) -> &$value = |whole| &whole.$field;
            #[used]
            #[cfg_attr(target_os = "none", unsafe(link_section = ".live_start"))]
            static START: $crate::live_data::LiveStart<$whole, $value> =
                $crate::live_data::LiveStart {
                    of: core::marker::PhantomData,
                    field: stringify!($field),
                    value: $start,
                };
        };
    };
    ($whole:ty = $start:expr) => {
        const _: () = {
            #[used]
            #[cfg_attr(target_os = "none", unsafe(link_section = ".live_start"))]
            static START: $crate::live_data::LiveStart<$whole, $whole> =
                $crate::live_data::LiveStart {
                    of: core::marker::PhantomData,
                    field: "",
                    value: $start,
                };
        };
    };
}
