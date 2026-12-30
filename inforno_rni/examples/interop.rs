//! Write containers for the independent reader in tests/vector.py. Every code
//! is new and used only here. Each line has these parts, separated by `|`:
//! what was done, the file, its image, who opens it, who doesn't, everyone in
//! the list, and what a device would remember.
use inforno_rni::{Change, Kind, Member, Role, Session, Unlock, credential};

const MAX: usize = 1 << 24;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn code() -> String {
    credential::access_code().unwrap().to_string()
}

fn id(session: &Session, name: &str) -> [u8; 16] {
    session.members().iter().find(|m| m.name == name && m.left.is_none()).unwrap().id
}

/// Bytes that compress badly, after the marker of SQLite.
fn image(size: usize) -> Vec<u8> {
    let mut state = 1u64;
    let mut image = b"SQLite format 3\0".to_vec();
    image.resize_with(size.max(16), || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 56) as u8
    });
    image
}

/// `good` has pairs of a credential and the name of whoever has it.
fn show(what: &str, file: &[u8], image: &[u8], session: &Session, good: &[(&str, &str)], bad: &[&str]) {
    let line = |m: &Member| format!("{}:{}:{}:{}", m.name, m.role as u8, m.joined, m.left.unwrap_or(0));
    let good: Vec<_> = good.iter().map(|(code, name)| format!("{code}={name}")).collect();
    let list: Vec<_> = session.members().iter().map(line).collect();
    println!(
        "{what}|{}|{}|{}|{}|{}|{}",
        hex(file), hex(image), good.join(","), bad.join(","), list.join(","), hex(&session.seen().to_bytes()),
    );
}

/// Store a change and go on with it.
fn store(session: &mut Session, image: &[u8], mut change: Change) -> Vec<u8> {
    let file = change.save(session, image, 1_800_000_000).unwrap();
    *session = change.stored();
    file
}

fn main() {
    let small = image(2000);
    let (alex, boris, vera) = (code(), code(), code());
    let (mut prepared, key) = Session::create(Kind::Folio, "Алекс", &alex).unwrap();
    let recovery = credential::recovery_code(&key);
    let file = prepared.save(&small, -1).unwrap();
    let mut root = prepared.stored();
    // People type in different ways.
    let typed = format!(" {}-{} ", alex[..5].to_lowercase(), &alex[5..]);
    let capitals = recovery.to_uppercase();
    show("a new container", &file, &small, &root, &[(&typed, "Алекс"), (&recovery, "Алекс"), (&capitals, "Алекс")], &[&boris]);

    let change = root.add_member("Борис", Role::Editor, &boris).unwrap();
    store(&mut root, &small, change);
    let change = root.add_member("Vera", Role::Reader, &vera).unwrap();
    let file = store(&mut root, &small, change);
    show("two members added", &file, &small, &root, &[(&alex, "Алекс"), (&boris, "Борис"), (&vera, "Vera")], &[]);

    let (mut editor, _) = Session::open(&file, Unlock::Code(&boris), MAX).unwrap();
    for size in [65_000, 65_536, 200_000] {
        let large = image(size);
        let file = editor.save(&large, i64::MAX).unwrap();
        show("an editor saves", &file, &large, &editor, &[(&boris, "Борис"), (&vera, "Vera")], &[]);
        root = root.take_over(&file, MAX).unwrap().0;
    }
    let change = root.set_role(id(&root, "Борис"), Role::Reader).unwrap();
    let file = store(&mut root, &small, change);
    show("the editor becomes a reader", &file, &small, &root, &[(&boris, "Борис"), (&vera, "Vera")], &[]);

    let vera_again = code();
    let change = root.renew_member(id(&root, "Vera"), &vera_again).unwrap();
    let file = store(&mut root, &small, change);
    show("a new code", &file, &small, &root, &[(&boris, "Борис"), (&vera_again, "Vera")], &[&vera]);

    let change = root.remove_member(id(&root, "Борис")).unwrap();
    let file = store(&mut root, &small, change);
    show("a member removed", &file, &small, &root, &[(&alex, "Алекс"), (&vera_again, "Vera")], &[&boris]);

    let alex_again = code();
    let change = root.replace_code(&alex_again).unwrap();
    store(&mut root, &small, change);
    let (change, key) = root.replace_recovery().unwrap();
    let recovery_again = credential::recovery_code(&key);
    store(&mut root, &small, change);
    let change = root.rename_member(id(&root, "Алекс"), "Саша").unwrap();
    let file = store(&mut root, &small, change);
    show(
        "root's own code, recovery key and name", &file, &small, &root,
        &[(&alex_again, "Саша"), (&recovery_again, "Саша"), (&vera_again, "Vera")], &[&alex, &recovery],
    );

    let new = root.new_keys().unwrap();
    let new_recovery = credential::recovery_code(&new.recovery);
    let mut good: Vec<_> = new.codes.iter().map(|(member, code)| (code.as_str(), member.name.as_str())).collect();
    good.push((&new_recovery, "Саша"));
    let file = store(&mut root, &small, new.change);
    show("new keys", &file, &small, &root, &good, &[&alex_again, &vera_again, &recovery_again]);

    // More sittings than a container remembers.
    let (mut prepared, key) = Session::create(Kind::Collection, "Alex", &alex).unwrap();
    let recovery = credential::recovery_code(&key);
    let mut file = prepared.save(&small, 0).unwrap();
    for sitting in 2..=514 {
        let (mut session, _) = Session::open(&file, Unlock::Recovery(&key), MAX).unwrap();
        file = session.save(&small, sitting).unwrap();
        if sitting >= 511 {
            show(&format!("{sitting} sittings"), &file, &small, &session, &[(&recovery, "Alex")], &[]);
        }
    }
}
