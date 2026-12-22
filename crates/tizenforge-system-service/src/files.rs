use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use tizenforge_system_install::copy_label;

/// The owner service and the root time service write to the same folder, so each file has its own temporary name.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let tmp = dir.join(format!(".{}.pending", name.to_string_lossy()));
    let _ = fs::remove_file(&tmp);
    // create_new does not follow a symbolic link, which matters for a root service.
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    copy_label(dir, &tmp)?;
    fs::rename(tmp, path)?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("tf-files-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("a");
        write_atomic(&path, "one").unwrap();
        write_atomic(&path, "two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
