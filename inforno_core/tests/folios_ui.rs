//! The "Folios" tab of the desktop's side panel. Run it like `desktop_ui`, on a
//! dedicated X11 display:
//! `cargo test --release --locked -p inforno_core --test folios_ui -- --ignored`
#![cfg(target_os = "linux")]
mod ui;
use inforno_core::db::{self, shelf::{self, Shelf}};
use std::{fs, io::Write, process::Stdio};

#[test]
#[ignore = "requires a release desktop binary and an isolated X11 session"]
fn folios_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (path, folder) = (base.join("notebook.rno"), base.join("shelf"));
    fs::create_dir(&folder).unwrap();
    let draft = folder.join("first_draft.rno");
    for file in [&path, &draft] {
        drop(db::connect_folio_db(file).unwrap());
    }
    fs::write(folder.join("broken.rno"), vec![7; 5000]).unwrap();
    let secret = folder.join("secret_plans.rni");
    let (code, key) = ui::encrypted(&secret);
    let data = base.join("home/data/inforno");
    let list = data.join("folio_list.json");
    shelf::change(&list, |s| s.folders = vec![folder.clone(), base.join("gone")]).unwrap();
    let plans = data.join("folios/My Plans.rno");
    let realm = base.join("home/config/inforno/realms/work");
    fs::create_dir_all(&realm).unwrap();
    // `hidden` has no duty in the desktop, and `lost` isn't there.
    fs::write(realm.join("realm2.yml"), format!(
        "tiers:\n  2: {{}}\nduties:\n  gui:\n    tier: 2\nfolios:\n  draft: {{ path: {draft:?}, duties: [gui] }}\n  \
         plans: {{ path: {plans:?}, duties: [gui] }}\n  hidden: {{ path: {path:?} }}\n  \
         lost: {{ path: {:?}, duties: [gui] }}\n", base.join("lost.rno"))).unwrap();
    let broken = fs::read(folder.join("broken.rno")).unwrap();

    let mut child = ui::script(&path, "folios").stdin(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), "{code}\n{key}\n-").unwrap();
    assert!(child.wait().unwrap().success());

    assert_eq!(ui::plain_notes(&draft), ["In the draft"]);
    assert_eq!(ui::notes(&secret, &code), ["In the secret"]);
    assert_eq!(ui::plain_notes(&plans), ["In the plans", "From a second window", "In the Realm"]);
    assert!(ui::plain_notes(&path).is_empty());
    assert_eq!(fs::read(folder.join("broken.rno")).unwrap(), broken);
    assert!(!base.join("lost.rno").exists(), "looking for a Folio must not create it");
    assert_eq!(shelf::load(&list), Shelf { folders: vec![folder], recent: vec![path] });
}
