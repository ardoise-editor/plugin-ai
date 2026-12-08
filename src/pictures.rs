//! The pictures given to an assistant: files of the user, or pasted (the
//! editor then keeps them in the folder `pasted` of the plugin).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// The largest picture sent.
pub const MOST: u64 = 20 * 1024 * 1024;
/// How long a picture pasted is kept.
const KEPT: Duration = Duration::from_secs(24 * 3600);

/// A picture as it is sent: its type and its bytes in base 64.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub media: String,
    pub data: String,
}

const TYPES: [(&str, &str); 4] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
];

fn media(start: &[u8]) -> Option<&'static str> {
    if start.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if start.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if start.starts_with(b"GIF8") {
        Some("image/gif")
    } else if start.starts_with(b"RIFF") && start.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// Whether a file is a picture an assistant can see: its name may lie.
pub fn is_picture(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let mut start = Vec::new();
    let file = std::fs::File::open(path);
    let read = file.and_then(|f| f.take(12).read_to_end(&mut start));
    read.is_ok() && media(&start).is_some()
}

pub fn read(path: &Path) -> Result<Picture, String> {
    let failed = |e: &str| format!("{}: {e}", path.display());
    let bytes = std::fs::read(path).map_err(|e| failed(&e.to_string()))?;
    let media = media(&bytes).ok_or_else(|| failed("not a picture"))?;
    Ok(Picture {
        media: media.into(),
        data: STANDARD.encode(bytes),
    })
}

/// Where the pictures pasted are.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("pasted")
}

/// Writes a picture of a past conversation, to show it.
pub fn keep(data_dir: &Path, picture: &Picture) -> Option<PathBuf> {
    use std::hash::{Hash, Hasher};
    let (_, extension) = TYPES.iter().find(|(m, _)| *m == picture.media)?;
    let mut hasher = std::hash::DefaultHasher::new();
    picture.data.hash(&mut hasher);
    let folder = folder(data_dir);
    let path = folder.join(format!("past-{:x}.{extension}", hasher.finish()));
    if !path.exists() {
        std::fs::create_dir_all(&folder).ok()?;
        let bytes = STANDARD.decode(&picture.data).ok()?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path).ok()?;
        std::io::Write::write_all(&mut file, &bytes).ok()?;
    }
    Some(path)
}

/// Removes the pictures pasted before yesterday: the conversations keep their
/// own.
pub fn clean(data_dir: &Path) {
    let files = std::fs::read_dir(folder(data_dir)).into_iter().flatten();
    for file in files.filter_map(Result::ok) {
        let written = file.metadata().and_then(|m| m.modified());
        let age = written.ok().and_then(|w| w.elapsed().ok());
        if age.is_some_and(|age| age > KEPT) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_known_by_what_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let named_wrong = file("a.png", b"\xff\xd8\xff\xe0 and the rest");
        assert!(is_picture(&named_wrong));
        let read = read(&named_wrong).unwrap();
        assert_eq!(read.media, "image/jpeg");
        assert!(!is_picture(&file("b.png", b"words")));
        assert!(!is_picture(&file("c.png", b"")));
        assert!(!is_picture(dir.path()));
        // One of a past conversation is the same again.
        let kept = keep(dir.path(), &read).unwrap();
        assert_eq!(
            std::fs::read(&kept).unwrap(),
            std::fs::read(&named_wrong).unwrap()
        );
        assert_eq!(keep(dir.path(), &read), Some(kept.clone()));
        clean(dir.path());
        assert!(kept.exists());
        let old = std::time::SystemTime::now() - 2 * KEPT;
        let opened = std::fs::File::options().write(true).open(&kept).unwrap();
        opened.set_modified(old).unwrap();
        clean(dir.path());
        assert!(!kept.exists());
    }
}
