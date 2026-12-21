use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=embed.py");
    println!("cargo:rerun-if-changed=../inforno_web/target/inforno-site.zip");
    let status = Command::new("python3")
        .arg("embed.py")
        .status()
        .expect("Python 3 is required at build time");
    assert!(
        status.success(),
        "Run sh inforno_web/build.sh from the repository root first"
    );
}
