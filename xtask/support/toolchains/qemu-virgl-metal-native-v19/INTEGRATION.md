# QEMU one-shot owned window front ordering V19

GTK92はGTK4103/surface15/commit2＋GPUframe1/native2へ到達したが、初回draw前に保持した
occlusion-visible=falseでWindowContentのPNG開始前に拒否した。config first-recordはempty、
GTK91の保護停止原因が解決した証拠ではない。原first failure/全回収を保持する。

0018はAppKit launch後の既存one-shotへorderFrontRegardlessを1回追加する。
通常makeKeyAndOrderFrontとbest-effort activate、window level/key/main ownership、
初回可視guard・current-process capture前後binding・全guest RGB/alphaを維持する。
毎frame前面化・OS設定・時刻0の受理・guest期限・Kernel/GPUの変更はない。

Apple公式と現SDK NSWindow.h:427が非active applicationのown windowをそのlevelの
前方へ移すAPIとして定める。呼出しそのものは可視成功の証明ではない。
https://developer.apple.com/documentation/appkit/nswindow/orderfrontregardless%28%29?language=objc

共有startup predicate5case、actual compiled startup methodのselector/一回性・launch順序、
そのAPIを欠くobjectの写しを拒否することを検査する。元121corpus/GPU/prefixはfresh v19へ束縛する。
Effect class: user-authorized owned-window startup UI。
Native execution: authority-free-local-diagnostic、fixed GTK93: qemu-guest-contained。
Acceptance eligible/release proof/direct merge: false。
Rollback anchor: 0dcae2bd3。GTK93はsurface deadlineで表示本線へ未到達。
後続GTK94bは測定HEAD72f89cec4/source0c1da3f7…で3枚全画素一致、native2/4/6、入力9件、
13ACK/Parent Final/全回収を確認した。
provider source-lockのguest_executed=falseはnative provider構築時の診断境界であり、
後続guest runの完了をこのmanifestへ書き戻さない。
導入順・再資格条件は[専用runbook](../../../../docs/ops/runbooks/qemu-virgl-metal-cli.md)を参照する。
