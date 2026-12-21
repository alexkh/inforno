//! Measure an existing disposable .rno without creating files.
use inforno_rne::{MAX_IMAGE, Session, Unlock};
use std::{env, fs, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args_os().nth(1).ok_or("provide a test .rno path")?;
    if fs::metadata(&path)?.len() > MAX_IMAGE as u64 {
        return Err("image too large".into());
    }
    let image = fs::read(path)?;
    let start = Instant::now();
    let (session, recovery) = Session::create("throwaway benchmark credential")?;
    let setup = start.elapsed();
    let mut samples = Vec::new();
    let mut size = 0;
    for _ in 0..11 {
        let start = Instant::now();
        let file = session.save(&image)?;
        samples.push(start.elapsed());
        size = file.len();
        let (_, decoded) = Session::open(&file, Unlock::Recovery(&recovery))?;
        assert_eq!(*decoded, image);
    }
    samples.sort();
    println!(
        "{} bytes -> {size} bytes, setup {setup:?}, median warm save {:?}",
        image.len(),
        samples[5]
    );
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        if let Some(peak) = status.lines().find(|s| s.starts_with("VmHWM:")) {
            println!("{peak}");
        }
    }
    Ok(())
}
