//! Cargo's build products under `out/cargo/<target>/<profile>/`.

use std::fs;
use std::io;
use std::os::unix::fs::{DirEntryExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

/// Gives the product `path` an inode of its own.
///
/// On Linux, Cargo makes `<profile>/<name>` a hard link to the file that rustc
/// wrote in `<profile>/deps/`, or in `<profile>/build/<package>/<hash>/out/`
/// with the newer layout. On macOS it makes a copy. The readers of a
/// product require a file with one name, so that nothing can change it under
/// another name. The link is replaced by a copy with the same content, mode
/// and modification time. Any other file with several names is left as it is,
/// and its reader refuses it.
pub fn detach_from_build(path: &Path) -> io::Result<()> {
    let named = match fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(());
    };
    if !named.is_file()
        || named.nlink() != 2
        || !(has(&directory.join("deps"), 0, &named)? || has(&directory.join("build"), 3, &named)?)
    {
        return Ok(());
    }
    let copy = directory.join(format!(
        ".{}.{}.own",
        name.to_string_lossy(),
        std::process::id()
    ));
    let replace = || -> io::Result<()> {
        let mut source = fs::File::open(path)?;
        let mut own = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(named.mode() & 0o777)
            .open(&copy)?;
        io::copy(&mut source, &mut own)?;
        own.set_modified(named.modified()?)?;
        fs::rename(&copy, path)
    };
    replace().inspect_err(|_| {
        let _ = fs::remove_file(&copy);
    })
}

/// Whether `directory`, down to `depth` levels below it, has a second name of
/// the file `named`.
fn has(directory: &Path, depth: usize, named: &fs::Metadata) -> io::Result<bool> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    // Another Cargo may remove its files while this one reads the directory.
    for entry in entries.flatten() {
        if entry.ino() == named.ino()
            && entry
                .metadata()
                .is_ok_and(|held| held.is_file() && held.dev() == named.dev())
        {
            return Ok(true);
        }
        if depth > 0
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && has(&entry.path(), depth - 1, named)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_the_build_becomes_a_file_of_its_own_and_other_links_stay() {
        let scratch = tempfile::tempdir().unwrap();
        let product = scratch.path().join("guest");
        for built in ["deps/guest-0123456789abcdef", "build/guest/0123/out/guest"] {
            let built = scratch.path().join(built);
            fs::create_dir_all(built.parent().unwrap()).unwrap();
            fs::write(&built, b"\x7fELF guest").unwrap();
            let _ = fs::remove_file(&product);
            fs::hard_link(&built, &product).unwrap();
            let before = fs::metadata(&product).unwrap();

            detach_from_build(&product).unwrap();
            let own = fs::metadata(&product).unwrap();
            assert_eq!((own.nlink(), fs::metadata(&built).unwrap().nlink()), (1, 1));
            assert_ne!(own.ino(), before.ino());
            assert_eq!(own.mode(), before.mode());
            assert_eq!(own.modified().unwrap(), before.modified().unwrap());
            assert_eq!(fs::read(&product).unwrap(), b"\x7fELF guest");
        }
        let own = fs::metadata(&product).unwrap();
        // Nothing to do for a file with one name, or for none.
        detach_from_build(&product).unwrap();
        assert_eq!(fs::metadata(&product).unwrap().ino(), own.ino());
        detach_from_build(&scratch.path().join("absent")).unwrap();

        // A second name elsewhere is not Cargo's: the reader has to see it.
        fs::hard_link(&product, scratch.path().join("alias")).unwrap();
        detach_from_build(&product).unwrap();
        assert_eq!(fs::metadata(&product).unwrap().nlink(), 2);
    }
}
