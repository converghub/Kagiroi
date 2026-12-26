//! Newer code for the desktop and the Kernel that run now, built inside their
//! own run.
//!
//! `xtask run --desktop` holds the checkout's broker for as long as the
//! desktop lives, so no other build may start here meanwhile. This run builds
//! instead, with the environment, features and flags its image was built
//! with: `scripts/kagiroi_update.py desktop` (or `kernel`) leaves a request in
//! [`FOLDER`], and the answer names the ELF. What it holds is checked and
//! packed by `kagiroi-pkg live-core`; the guest takes it only as a signed
//! package.
//!
//! The Kernel takes newer code only with a signature of its own
//! (`abi::kernel_code`). Its key is made for this run, never leaves this
//! process and ends with it: the Kernel is given the public half at its start
//! ([`kernel_key`]), and a packed file is signed here on request.
use crate::env::arch::TargetArch;
use abi::kernel_code as wire;
use anyhow::{Context, Result, ensure};
use ed25519_dalek::{Signer as _, SigningKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Under `out/desktop`, which the storage lifecycle keeps.
const FOLDER: &str = "desktop/live-core";
/// The ELF this desktop was started from.
const STARTED: &str = "started.elf";
const STARTED_KERNEL: &str = "started-kernel.elf";
/// Links new Kernel code: the bundled linker without the image's own script.
const KERNEL_LINKER: &str = "kernel-linker";
const REQUEST: &str = "request.json";
const ANSWER: &str = "answer.json";
/// Says that a run answers requests; gone when it ends.
const SERVING: &str = "serving.json";
const POLL: Duration = Duration::from_millis(300);

static KERNEL_KEY: OnceLock<String> = OnceLock::new();

/// The public key the Kernel of this run is to take newer code with, in hex.
pub(crate) fn kernel_key() -> Option<&'static str> {
    KERNEL_KEY.get().map(String::as_str)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    /// Build DisplayOS with the linker script `file`.
    Desktop,
    /// Build the Kernel with the linker script `file`.
    Kernel,
    /// Sign the packed Kernel code `file` in place.
    Sign,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    kind: Kind,
    /// A file in [`FOLDER`].
    file: String,
}

#[derive(Debug, Serialize)]
struct Answer<'a> {
    id: &'a str,
    ok: bool,
    /// Files in [`FOLDER`].
    file: Option<String>,
    log: String,
}

/// Answers requests until it is dropped.
pub(crate) struct Builder {
    ended: Arc<AtomicBool>,
    serving: PathBuf,
}

impl Builder {
    /// `None` with a line for the person when this run cannot build. `began`
    /// is a time before the run read its first source.
    pub(crate) fn start(arch: TargetArch, release: bool, began: SystemTime) -> Option<Self> {
        match Self::try_start(arch, release, began) {
            Ok(builder) => Some(builder),
            Err(why) => {
                println!("ℹ️ desktop: 動かしたままの更新は使えません: {why:#}");
                None
            }
        }
    }

    fn try_start(arch: TargetArch, release: bool, began: SystemTime) -> Result<Self> {
        let here = std::env::current_dir()?;
        let folder = here
            .join(crate::paths::out_paths::resolve_out_dir())
            .join(FOLDER);
        fs::create_dir_all(&folder)?;
        // Another desktop of this checkout cannot run now; what one left is
        // of an earlier start.
        for old in [REQUEST, ANSWER] {
            remove(&folder.join(old))?;
        }
        let kernel = super::build::kernel_output_path(arch, release);
        // What each build read last, by Cargo's own account.
        let read = serde_json::json!({
            "desktop": here.join(elf(arch, release)).with_extension("d"),
            "kernel": here.join(&kernel).with_extension("d"),
        });
        for (from, name) in [(elf(arch, release), STARTED), (kernel, STARTED_KERNEL)] {
            let part = folder.join("started.part");
            fs::copy(&from, &part).with_context(|| format!("{}", from.display()))?;
            fs::rename(&part, folder.join(name))?;
        }
        write_kernel_linker(&folder.join(KERNEL_LINKER))?;
        let key = SigningKey::from_bytes(&rand::random());
        let _ = KERNEL_KEY.set(hex::encode(key.verifying_key().as_bytes()));
        let serving = folder.join(SERVING);
        // The start tells two runs apart that got the same number.
        let millis = |time: SystemTime| -> Result<u64> {
            Ok(time.duration_since(UNIX_EPOCH)?.as_millis() as u64)
        };
        let part = folder.join("serving.part");
        fs::write(
            &part,
            serde_json::json!({
                "pid": std::process::id(),
                "since": millis(SystemTime::now())?,
                "began": millis(began)?,
                "read": read,
            })
            .to_string(),
        )?;
        fs::rename(&part, &serving)?;
        let ended = Arc::new(AtomicBool::new(false));
        let stop = ended.clone();
        std::thread::Builder::new()
            .name("live-core".into())
            .spawn(move || serve(&folder, arch, release, &key, &stop))?;
        Ok(Self { ended, serving })
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
        let _ = fs::remove_file(&self.serving);
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// The shared build flags name the image's linker script, relative to the
/// checkout; new code brings its own, and the linker takes one.
fn write_kernel_linker(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let told = std::process::Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .context("rustc")?;
    let libraries = String::from_utf8(told.stdout)?;
    let linker = Path::new(libraries.trim())
        .with_file_name("bin")
        .join("rust-lld");
    ensure!(linker.is_file(), "{} が無い", linker.display());
    let text = format!(
        "#!/bin/sh\nfor word do\n  shift\n  [ \"$word\" = -Tkernel/linker-aarch64.ld ] || set -- \"$@\" \"$word\"\ndone\nexec '{}' \"$@\"\n",
        linker.display()
    );
    fs::write(path, text)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// DisplayOS as Cargo leaves it.
pub(crate) fn elf(arch: TargetArch, release: bool) -> PathBuf {
    crate::paths::out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(crate::env::build_env::cargo_profile_dir(release))
        .join("displayos")
}

fn serve(folder: &Path, arch: TargetArch, release: bool, key: &SigningKey, ended: &AtomicBool) {
    while !ended.load(Ordering::Acquire) {
        std::thread::sleep(POLL);
        let path = folder.join(REQUEST);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let _ = fs::remove_file(&path);
        let request = match parse(&bytes) {
            Ok(request) => request,
            Err(why) => {
                println!("ℹ️ desktop: 新しいコードの依頼を読めません: {why:#}");
                continue;
            }
        };
        println!(
            "🔁 desktop: 新しい{}のコードを{} ({})",
            if request.kind == Kind::Desktop {
                "本体"
            } else {
                "カーネル"
            },
            if request.kind == Kind::Sign {
                "署名しています"
            } else {
                "作っています"
            },
            request.id
        );
        let log = format!("{}.log", request.id);
        let done = match request.kind {
            Kind::Sign => {
                sign_file(&folder.join(&request.file), key).map(|()| request.file.clone())
            }
            _ => build(folder, &request, &log, arch, release),
        };
        if let Err(why) = &done {
            println!("❌ desktop: 新しいコードを作れませんでした: {why:#}");
        }
        let answer = Answer {
            id: &request.id,
            ok: done.is_ok(),
            file: done.ok(),
            log,
        };
        let part = folder.join("answer.part");
        let told = serde_json::to_vec(&answer)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(fs::write(&part, bytes)?))
            .and_then(|()| Ok(fs::rename(&part, folder.join(ANSWER))?));
        if let Err(why) = told {
            println!("❌ desktop: 新しいコードの答えを書けません: {why:#}");
        }
    }
}

/// Names are single words: nothing outside the folder is named by a request.
fn parse(bytes: &[u8]) -> Result<Request> {
    let request: Request = serde_json::from_slice(bytes)?;
    for word in [&request.id, &request.file] {
        ensure!(
            !word.is_empty()
                && word.len() <= 80
                && !word.starts_with('.')
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte)),
            "名前の決まりに合わない: {word:?}"
        );
    }
    Ok(request)
}

fn build(
    folder: &Path,
    request: &Request,
    log: &str,
    arch: TargetArch,
    release: bool,
) -> Result<String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let script = folder.join(&request.file);
    let log = fs::File::create(folder.join(log))?;
    let built = if request.kind == Kind::Kernel {
        runtime.block_on(super::build::build_kernel_live_async(
            arch,
            release,
            &script,
            &folder.join(KERNEL_LINKER),
            log,
        ))?
    } else {
        runtime.block_on(super::build::build_displayos_live_async(
            arch, release, &script, log,
        ))?;
        elf(arch, release)
    };
    let name = format!("{}.elf", request.id);
    fs::copy(built, folder.join(&name))?;
    Ok(name)
}

fn sign_file(path: &Path, key: &SigningKey) -> Result<()> {
    let mut bytes = fs::read(path).with_context(|| format!("{}", path.display()))?;
    sign(&mut bytes, key)?;
    let part = path.with_extension("part");
    fs::write(&part, bytes)?;
    fs::rename(&part, path)?;
    Ok(())
}

/// Signs packed Kernel code. Only a whole file is: the signature is over the
/// head, and the head holds the digest of the rest.
fn sign(bytes: &mut [u8], key: &SigningKey) -> Result<()> {
    let (page, contents) = bytes
        .split_first_chunk_mut::<{ wire::PAGE }>()
        .context("見出しが無い")?;
    let head = wire::Head::decode(page).context("見出しを読めない")?;
    ensure!(
        head.file_bytes() == (wire::PAGE + contents.len()) as u64
            && Sha256::digest(&*contents)[..] == head.contents,
        "見出しと中身が合わない"
    );
    let message = [&wire::CONTEXT[..], &page[..wire::SIGNED]].concat();
    page[wire::SIGNED..].copy_from_slice(&key.sign(&message).to_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_names_files_of_the_folder_only() {
        let request =
            parse(br#"{"id":"20261223-0815","kind":"kernel","file":"20261223-0815.ld"}"#).unwrap();
        assert_eq!(request.file, "20261223-0815.ld");
        assert_eq!(request.kind, Kind::Kernel);
        for bad in [
            r#"{"id":"../x","kind":"desktop","file":"a.ld"}"#,
            r#"{"id":"x","kind":"desktop","file":"a/b.ld"}"#,
            r#"{"id":"x","kind":"desktop","file":""}"#,
            r#"{"id":"x","kind":"other","file":"a.ld"}"#,
            r#"{"id":"x","kind":"sign","file":"a.ld","more":1}"#,
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_whole_file_is_signed_and_the_kernel_can_check_it() {
        use ed25519_dalek::Signature;
        let contents = vec![7; 3 * wire::PAGE];
        let segment = |index: u64| wire::Segment {
            address: 0x5f00_0000 + index * wire::BLOCK,
            file: wire::PAGE as u64,
            size: wire::PAGE as u64,
        };
        let head = wire::Head {
            vectors: 0x5f00_0000,
            probe: 0x5f00_0800,
            started: [(1, 1); 2],
            started_digest: [1; 32],
            segments: [segment(0), segment(1), segment(2)],
            contents: Sha256::digest(&contents).into(),
        };
        let mut page = [0; wire::PAGE];
        head.encode(&mut page);
        let mut file = [&page[..], &contents].concat();
        let key = SigningKey::from_bytes(&[3; 32]);
        sign(&mut file, &key).unwrap();
        let signature = Signature::from_slice(&file[wire::SIGNED..wire::PAGE]).unwrap();
        let message = [&wire::CONTEXT[..], &file[..wire::SIGNED]].concat();
        key.verifying_key()
            .verify_strict(&message, &signature)
            .unwrap();

        let last = file.len() - 1;
        file[last] ^= 1;
        assert!(sign(&mut file, &key).is_err());
        file[last] ^= 1;
        file.pop();
        assert!(sign(&mut file, &key).is_err());
        assert!(sign(&mut [0; 100], &key).is_err());
    }
}
