//! Only fixed repository sources are eligible. The recipe contains data, never
//! compiler switches, paths, or C++ text supplied by a program or a user.
use std::{env, fmt::Write, fs, path::PathBuf, process::Command};

pub(super) fn build() {
    println!("cargo:rustc-check-cfg=cfg(kagiroi_cpp_notes)");
    println!("cargo:rerun-if-changed=cpp/build.rs");
    if env::var_os("CARGO_FEATURE_CPP_NOTES").is_none()
        || env::var("TARGET").as_deref() != Ok("aarch64-unknown-none")
    {
        return;
    }
    println!("cargo:rustc-cfg=kagiroi_cpp_notes");
    println!("cargo:rerun-if-changed=cpp/selection.txt");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let trial = env::var_os("CARGO_FEATURE_CPP_NOTES_TRIAL").is_some();
    let recipe = include_str!("selection.txt");
    let args: Vec<_> = recipe.split_whitespace().collect();
    assert!(matches!(args.len(), 3 | 4 | 6));
    let generation = args[0].parse::<u32>().expect("generation");
    assert!(generation <= 11);
    let visited = u32::from_str_radix(args[2], 16).expect("previously tested widths");
    let done = if generation == 0 {
        0
    } else {
        (1 + generation * 3).min(32)
    };
    assert_eq!(visited.count_ones(), done);
    assert_eq!(args.len() - 3, (32 - done).min(3) as usize);
    assert!(!trial || done < 32, "all word groups measured");
    let mut widths = Vec::new();
    for field in [args[1]].into_iter().chain(args[3..].iter().copied()) {
        let width = field.parse::<u32>().expect("word group");
        assert!(width < 32 && !widths.contains(&width));
        if widths.is_empty() {
            assert!(
                generation == 0 && width == 0 || visited & 1 != 0 && visited & (1 << width) != 0
            );
        } else {
            assert!(
                width > 0 && visited & (1 << width) == 0,
                "do not repeat candidates"
            );
        }
        widths.push(width);
    }
    let proposed = widths[1..]
        .iter()
        .map(|w| format!(" {w}"))
        .collect::<String>();
    assert_eq!(
        recipe,
        format!("{generation} {} {visited:08x}{proposed}\n", widths[0])
    );
    let mut declarations = String::from("unsafe extern \"C\" {\n");
    let mut entries = String::new();
    let count = if trial { widths.len() } else { 1 };
    for (slot, width) in widths.into_iter().take(count).enumerate() {
        let symbol = format!("cpp_notes_{width}");
        let section = format!("memo_scan_{width}");
        let source = if width == 0 {
            "cpp/summary.cpp"
        } else {
            "cpp/wide.cpp"
        };
        let header = out.join(format!("{symbol}.h"));
        fs::write(
            &header,
            format!("#pragma clang section text=\"{section}\"\n"),
        )
        .unwrap();
        let object = out.join(format!("{symbol}.o"));
        let ok = Command::new("clang++")
            .args([
                "--target=aarch64-unknown-none",
                "-std=c++20",
                "-O3",
                "-mgeneral-regs-only",
                "-ffreestanding",
                "-fno-rtti",
                "-fno-exceptions",
                "-fno-stack-protector",
                "-fno-unwind-tables",
                "-fno-asynchronous-unwind-tables",
                "-Wall",
                "-Wextra",
                "-Werror",
            ])
            .arg(format!("-DGROUP={width}"))
            .arg(format!("-Dsummarize={symbol}"))
            .arg("-include")
            .arg(&header)
            .arg("-c")
            .arg(source)
            .arg("-o")
            .arg(&object)
            .status()
            .expect("clang++ for native C++ notes");
        assert!(ok.success(), "build {symbol}");
        println!("cargo:rerun-if-changed={source}");
        println!("cargo:rustc-link-arg-bin=displayos={}", object.display());
        writeln!(declarations, "fn {symbol}(p:*const u8,n:u32)->Counts;").unwrap();
        if slot == 0 {
            writeln!(
                declarations,
                "}}\nconst ACTIVE: Scan = {symbol};\nunsafe extern \"C\" {{"
            )
            .unwrap();
        }
        {
            writeln!(
                declarations,
                "static __start_{section}:u8;\nstatic __stop_{section}:u8;"
            )
            .unwrap();
            writeln!(entries,"Arm{{width:{width}, scan:{symbol}, region:|| {{(core::ptr::addr_of!(__start_{section}) as usize,core::ptr::addr_of!(__stop_{section}) as usize)}}}},").unwrap();
        }
    }
    declarations.push_str("}\n");
    {
        writeln!(declarations,"const GENERATION:u32={generation};\nconst VISITED:u32={visited};\nconst ARMS:[Arm;{count}]=[{entries}];").unwrap();
    }
    fs::write(out.join("cpp_notes.rs"), declarations).unwrap();
}
