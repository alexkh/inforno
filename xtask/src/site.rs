//! `cargo xtask package-site`: the release ZIP of Inforno Web for a static
//! server or `inforno_server`. No upload or credentials.
//!
//! An explicit inventory keeps stale builds, hidden files and local notes
//! out of the archive. `inforno_server/build.rs` checks the same list.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

/// Needed to start the app.
const REQUIRED: &[&str] = &[
    "app.js",
    "app.css",
    "inforno_web.svg",
    "folders.js",
    "folios.js",
    "opening.js",
    "storage.js",
    "worker.js",
    "rni.js",
    "inforno_web.js",
    "inforno_web_bg.wasm",
];
/// Fonts the user can turn on.
const OPTIONAL: &[&str] = &["NotoColorEmoji.ttf", "NotoSansCJKsc-Regular.otf"];
/// Downloaded only when an encrypted Folio is created, opened or unlocked.
const LAZY: &[&str] = &[
    "rni_worker.js",
    "inforno_rni_web.js",
    "inforno_rni_web_bg.wasm",
];

pub fn package(root: &Path) -> Result<(), String> {
    let target = root.join("inforno_web/target");
    let site = target.join("site/inforno");
    let read = |name: &str| {
        let path = site.join(name);
        fs::read(&path).map_err(|e| format!("can't read {}: {e}", path.display()))
    };
    let mut assets = Vec::new();
    for &name in REQUIRED.iter().chain(OPTIONAL).chain(LAZY) {
        assets.push((name, read(name)?));
    }
    let mut html = String::from_utf8(read("index.html")?).map_err(|_| "index.html is not UTF-8")?;

    // The folder name changes whenever any file does, so browsers and
    // servers may cache assets forever.
    let mut digest = Sha256::new();
    for (name, data) in &assets {
        digest.update(name.as_bytes());
        digest.update([0]);
        digest.update(Sha256::digest(data));
    }
    let version = format!("assets/{}", &hex(&digest.finalize())[..24]);
    for entry in ["app.js", "app.css", "inforno_web.svg"] {
        let quoted = format!("\"{entry}\"");
        if html.matches(&quoted).count() != 1 {
            return Err(format!("index.html must refer to {entry} exactly once"));
        }
        html = html.replace(&quoted, &format!("\"{version}/{entry}\""));
    }

    let size = |names: &[&str]| -> io::Result<usize> {
        let mut total = 0;
        for (name, data) in &assets {
            if names.contains(name) {
                total += gzip_len(data)?;
            }
        }
        Ok(total)
    };
    let fail = |e: io::Error| format!("can't compress: {e}");
    let initial = gzip_len(html.as_bytes()).map_err(fail)? + size(REQUIRED).map_err(fail)?;
    println!(
        "{version} · initial gzip estimate {:.2} MB",
        initial as f64 / 1e6
    );
    let extra = size(LAZY).map_err(fail)?;
    println!(
        "encryption module on demand · gzip estimate {:.2} MB",
        extra as f64 / 1e6
    );

    let archive = target.join("inforno-site.zip");
    let partial = target.join("inforno-site.tmp");
    write_zip(&partial, &version, &assets, html.as_bytes())
        .map_err(|e| format!("can't write {}: {e}", partial.display()))?;
    fs::rename(&partial, &archive)
        .map_err(|e| format!("can't replace {}: {e}", archive.display()))?;
    println!("{}", archive.display());
    Ok(())
}

/// Entries in inventory order, then index.html. A fixed date and fixed
/// permissions make the archive the same on every machine, and readable by
/// a web server account after unpacking.
fn write_zip(
    path: &Path,
    version: &str,
    assets: &[(&str, Vec<u8>)],
    html: &[u8],
) -> zip::result::ZipResult<()> {
    let mut zip = ZipWriter::new(File::create(path)?);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    for (name, data) in assets {
        zip.start_file(format!("{version}/{name}"), options)?;
        zip.write_all(data)?;
    }
    zip.start_file("index.html", options)?;
    zip.write_all(html)?;
    zip.finish()?.sync_all()?;
    Ok(())
}

/// Bytes after gzip at level 6, as a server compressing on the fly sends.
fn gzip_len(data: &[u8]) -> io::Result<usize> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::new(6));
    gz.write_all(data)?;
    Ok(gz.finish()?.len())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
