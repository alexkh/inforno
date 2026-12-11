//! Keeps image links in rendered text to ordinary image files.
//!
//! The Markdown viewer turns `![alt](path)` into a `file://` load, and
//! egui_extras' file loader reads whatever that names into memory, whole,
//! as soon as the message is drawn. A model's reply, or a Folio from someone
//! else, can name anything: `/dev/zero` never ends, and the read grows until
//! the system kills Inforno, again each time the chat is opened. On Windows
//! a path on another machine (`\\host\share\x.png`) makes Windows log in to
//! that machine, which rendered text must never cause.
//!
//! [`FileGuard`] is asked before the file loader (egui asks the loader added
//! last first) and refuses what isn't a regular file of a sane size on this
//! machine. Everything else it leaves to the loaders behind it.

use std::path::{Component, Path, PathBuf, Prefix};

use egui::load::{BytesLoadResult, BytesLoader, LoadError};

/// The largest file an image link may load.
const MAX_IMAGE_FILE: u64 = 64 * 1024 * 1024;

const PROTOCOL: &str = "file://";

/// Add it after `egui_extras::install_image_loaders`.
#[derive(Default)]
pub struct FileGuard;

impl BytesLoader for FileGuard {
    fn id(&self) -> &str {
        egui::generate_loader_id!(FileGuard)
    }

    fn load(&self, _ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        match uri.strip_prefix(PROTOCOL).and_then(refusal) {
            Some(why) => Err(LoadError::Loading(why)),
            // Not a file, or a file that may load: the next loader's.
            None => Err(LoadError::NotSupported),
        }
    }

    fn forget(&self, _uri: &str) {}

    fn forget_all(&self) {}

    fn byte_size(&self) -> usize {
        0
    }
}

/// Why the file a `file://` URI names (`rest` is what follows the scheme)
/// must not be loaded, if it mustn't. The file loader tries the path as
/// written, then with `%XX` decoded, so both are checked.
fn refusal(rest: &str) -> Option<String> {
    let mut paths = vec![uri_path_to_path(rest)];
    if let Some(decoded) = percent_decode(rest) {
        paths.push(decoded);
    }
    paths.iter().find_map(|path| refuse_path(path))
}

fn refuse_path(path: &Path) -> Option<String> {
    // Only Windows paths have a prefix: a drive is fine, another machine
    // (`\\host\share`) or a device (`\\.\`) isn't.
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    {
        return Some("image links may only name files on this computer's drives".into());
    }
    // A missing file is the file loader's to report.
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return Some("image links may only name ordinary files".into());
    }
    if meta.len() > MAX_IMAGE_FILE {
        return Some(format!(
            "this file is larger than {} MiB, too large for an image link",
            MAX_IMAGE_FILE / (1024 * 1024)
        ));
    }
    None
}

/// The path the file loader makes of a URI (egui_extras' `uri_path_to_path`).
#[cfg(windows)]
fn uri_path_to_path(rest: &str) -> PathBuf {
    match rest.strip_prefix('/') {
        Some(local) => PathBuf::from(local),
        None => PathBuf::from(format!("\\\\{rest}")),
    }
}

#[cfg(not(windows))]
fn uri_path_to_path(rest: &str) -> PathBuf {
    PathBuf::from(rest)
}

/// `rest` with its `%XX` escapes decoded, if it has any.
fn percent_decode(rest: &str) -> Option<PathBuf> {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut decoded_any = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            decoded_any = true;
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    if !decoded_any {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(out).ok().map(|s| uri_path_to_path(&s))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn load(uri: &str) -> BytesLoadResult {
        FileGuard.load(&egui::Context::default(), uri)
    }

    fn refused(uri: &str) -> bool {
        matches!(load(uri), Err(LoadError::Loading(_)))
    }

    fn passed_on(uri: &str) -> bool {
        matches!(load(uri), Err(LoadError::NotSupported))
    }

    #[test]
    fn only_ordinary_files_of_a_sane_size_load() {
        let dir = std::env::temp_dir().join(format!("inforno_image_guard_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| format!("file://{}", dir.join(name).display());

        std::fs::write(dir.join("small.png"), b"not really a png").unwrap();
        assert!(passed_on(&file("small.png")));
        // A missing file is the file loader's to report.
        assert!(passed_on(&file("missing.png")));

        // Devices, folders, and links to them.
        assert!(refused("file:///dev/zero"));
        assert!(refused("file:///dev/urandom"));
        assert!(refused(&format!("file://{}", dir.display())));
        std::os::unix::fs::symlink("/dev/zero", dir.join("link.png")).unwrap();
        assert!(refused(&file("link.png")));
        // The file loader would decode this one itself.
        assert!(refused("file:///dev/zer%6F"));
        assert!(refused("file:///dev/%7Aero"));

        // A sparse file just over the limit, and one at it.
        let big = std::fs::File::create(dir.join("big.png")).unwrap();
        big.set_len(MAX_IMAGE_FILE + 1).unwrap();
        assert!(refused(&file("big.png")));
        big.set_len(MAX_IMAGE_FILE).unwrap();
        assert!(passed_on(&file("big.png")));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn other_uris_are_someone_elses() {
        for uri in [
            "bytes://math_1.svg",
            "https://example.com/x.png",
            "data:image/png;base64,AA",
            "",
        ] {
            assert!(passed_on(uri), "{uri}");
        }
    }

    #[test]
    fn escapes_are_decoded_as_the_file_loader_does() {
        assert_eq!(percent_decode("/a%20b%2Fc"), Some(PathBuf::from("/a b/c")));
        // Nothing to decode, and escapes that aren't ones.
        assert_eq!(percent_decode("/plain"), None);
        assert_eq!(percent_decode("/50%zz%4"), None);
    }
}
