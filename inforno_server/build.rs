//! Turns the local release ZIP into a closed route table, never a
//! filesystem root: the server answers only these paths.

use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};

const BUNDLE: &str = "../inforno_web/target/inforno-site.zip";
/// The same inventory as `cargo xtask package-site`, in its order.
const NAMES: &[&str] = &[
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
    "NotoColorEmoji.ttf",
    "NotoSansCJKsc-Regular.otf",
    "rni_worker.js",
    "inforno_rni_web.js",
    "inforno_rni_web_bg.wasm",
];

fn main() {
    println!("cargo:rerun-if-changed={BUNDLE}");
    if let Err(e) = embed() {
        panic!("{e}. Run sh inforno_web/build.sh from the repository root first");
    }
}

fn embed() -> Result<(), String> {
    let out = PathBuf::from(env::var("OUT_DIR").map_err(|e| e.to_string())?);
    let file = File::open(BUNDLE).map_err(|e| format!("can't open {BUNDLE}: {e}"))?;
    let mut bundle = zip::ZipArchive::new(file).map_err(|e| format!("{BUNDLE}: {e}"))?;
    let html = read(&mut bundle, "index.html")?;
    let prefix = asset_prefix(&html).ok_or("index.html names no asset folder")?;
    let paths: Vec<String> = NAMES
        .iter()
        .map(|name| format!("{prefix}{name}"))
        .chain(["index.html".to_owned()])
        .collect();
    let mut expected: Vec<&str> = paths.iter().map(String::as_str).collect();
    let listed: Vec<String> = bundle
        .file_names()
        .map(|name| name.map(|n| n.into_owned()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{BUNDLE}: {e}"))?;
    let mut listed: Vec<&str> = listed.iter().map(String::as_str).collect();
    expected.sort_unstable();
    listed.sort_unstable();
    if listed != expected {
        return Err("Unexpected release ZIP contents".into());
    }

    let mut digest = Sha256::new();
    let mut rows = Vec::new();
    for path in &paths {
        let data = if path == "index.html" {
            html.clone()
        } else {
            read(&mut bundle, path)?
        };
        let name = path.rsplit('/').next().unwrap_or(path);
        if path != "index.html" {
            digest.update(name.as_bytes());
            digest.update([0]);
            digest.update(Sha256::digest(&data));
        }
        let file = format!("{name}.gz");
        let mut gz = GzEncoder::new(Vec::new(), Compression::best());
        gz.write_all(&data)
            .and_then(|()| gz.finish())
            .and_then(|bytes| fs::write(out.join(&file), bytes))
            .map_err(|e| format!("can't write {file}: {e}"))?;
        let mime = match name.rsplit('.').next() {
            Some("html") => "text/html; charset=utf-8",
            Some("css") => "text/css",
            Some("svg") => "image/svg+xml",
            Some("js") => "text/javascript",
            Some("wasm") => "application/wasm",
            Some("ttf") => "font/ttf",
            Some("otf") => "font/otf",
            _ => return Err(format!("no MIME type for {name}")),
        };
        rows.push(format!(
            "Asset {{ path: \"/{path}\", mime: \"{mime}\", size: {}, \
             gzip: include_bytes!(\"{file}\"), plain: OnceLock::new() }}",
            data.len()
        ));
    }
    let mut hex = String::new();
    for byte in digest.finalize() {
        write!(hex, "{byte:02x}").expect("writing to a String");
    }
    if prefix != format!("assets/{}/", &hex[..24]) {
        return Err("Release asset digest mismatch".into());
    }
    let table = format!(
        "static ASSETS: [Asset; {}] = [\n{}\n];\n",
        rows.len(),
        rows.join(",\n")
    );
    fs::write(out.join("assets.rs"), table).map_err(|e| format!("can't write assets.rs: {e}"))
}

/// One entry, checked against its CRC while reading.
fn read(bundle: &mut zip::ZipArchive<File>, path: &str) -> Result<Vec<u8>, String> {
    let mut entry = bundle.by_name(path).map_err(|e| format!("{path}: {e}"))?;
    let mut data = Vec::new();
    entry
        .read_to_end(&mut data)
        .map_err(|e| format!("{path}: {e}"))?;
    Ok(data)
}

/// The folder in `src="assets/<24 hex digits>/app.js"`.
fn asset_prefix(html: &[u8]) -> Option<String> {
    let html = std::str::from_utf8(html).ok()?;
    html.match_indices("src=\"assets/").find_map(|(at, mark)| {
        let rest = &html[at + mark.len()..];
        let hash = rest.get(..24)?;
        let valid = hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        (valid && rest[24..].starts_with("/app.js\"")).then(|| format!("assets/{hash}/"))
    })
}
