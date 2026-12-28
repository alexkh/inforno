//! File names that Inforno makes up itself, for the Desktop and the Web. The
//! convention is in `inforno_rni/FORMAT_RNI.md`, section 7.5. A name that a
//! person typed is never changed.

/// The longest name, without its ending.
const LONGEST: usize = 60;

/// How each letter is written. Everything that isn't here becomes `_`.
const LETTERS: &[(&str, &str)] = &[
    ("a", "а"), ("b", "б"), ("v", "в"), ("g", "гґ"), ("d", "д"), ("e", "еэ"), ("yo", "ё"),
    ("ye", "є"), ("zh", "ж"), ("z", "з"), ("i", "иі"), ("yi", "ї"), ("y", "йы"), ("k", "к"),
    ("l", "л"), ("m", "м"), ("n", "н"), ("o", "о"), ("p", "п"), ("r", "р"), ("s", "с"),
    ("t", "т"), ("u", "уў"), ("f", "ф"), ("kh", "х"), ("ts", "ц"), ("ch", "ч"), ("sh", "ш"),
    ("shch", "щ"), ("yu", "ю"), ("ya", "я"), ("", "ъь"),
    ("a", "àáâãäåāăąǎǟǡǻȁȃȧḁạảấầẩẫậắằẳẵặ"),
    ("b", "ḃḅḇ"),
    ("c", "çćĉċčḉ"),
    ("d", "ďḋḍḏḑḓđ"),
    ("e", "èéêëēĕėęěȅȇȩḕḗḙḛḝẹẻẽếềểễệ"),
    ("f", "ḟ"),
    ("g", "ĝğġģǧǵḡ"),
    ("h", "ĥȟḣḥḧḩḫẖħ"),
    ("i", "ìíîïĩīĭįǐȉȋḭḯỉịı"),
    ("j", "ĵǰ"),
    ("k", "ķǩḱḳḵ"),
    ("l", "ĺļľḷḹḻḽł"),
    ("m", "ḿṁṃ"),
    ("n", "ñńņňǹṅṇṉṋ"),
    ("o", "òóôõöōŏőơǒǫǭȍȏȫȭȯȱṍṏṑṓọỏốồổỗộớờởỡợø"),
    ("p", "ṕṗ"),
    ("r", "ŕŗřȑȓṙṛṝṟ"),
    ("s", "śŝşšșṡṣṥṧṩ"),
    ("t", "ţťțṫṭṯṱẗŧ"),
    ("u", "ùúûüũūŭůűųưǔǖǘǚǜȕȗṳṵṷṹṻụủứừửữự"),
    ("v", "ṽṿ"),
    ("w", "ŵẁẃẅẇẉẘ"),
    ("x", "ẋẍ"),
    ("y", "ýÿŷȳẏẙỳỵỷỹ"),
    ("z", "źżžẑẓẕ"),
    ("ae", "æǣǽ"), ("oe", "œ"), ("ss", "ß"), ("th", "þ"), ("d", "ð"),
];

/// Letters that some systems, such as macOS, store as a letter and a mark.
/// All other marks are accents, which are left out.
const COMPOSED: &[(char, char, char)] = &[
    ('и', '\u{306}', 'й'), ('у', '\u{306}', 'ў'), ('е', '\u{308}', 'ё'), ('і', '\u{308}', 'ї'),
];

/// A file name without its ending for `text`, such as a chat's title: only
/// `a` to `z`, `0` to `9` and `_`.
pub fn file_name(text: &str) -> String {
    let mut name = String::new();
    let mut letters = text.chars().flat_map(char::to_lowercase).peekable();
    while let Some(mut c) = letters.next() {
        while let Some(mark) = letters.next_if(|c| ('\u{300}'..='\u{36f}').contains(c)) {
            c = COMPOSED.iter().find(|(a, b, _)| (*a, *b) == (c, mark)).map_or(c, |(_, _, whole)| *whole);
        }
        let mut one = [0; 4];
        let written = if c.is_ascii_alphanumeric() {
            &*c.encode_utf8(&mut one)
        } else {
            LETTERS.iter().find(|(_, letters)| letters.contains(c)).map_or("_", |(latin, _)| latin)
        };
        if written != "_" {
            name.push_str(written);
        } else if !name.is_empty() && !name.ends_with('_') {
            name.push('_');
        }
    }
    name.truncate(LONGEST); // all of it is ASCII
    name.truncate(name.trim_end_matches('_').len());
    if name.is_empty() {
        return "folio".into();
    }
    // Windows keeps these for devices, whatever the ending.
    let device = matches!(name.as_str(), "con" | "prn" | "aux" | "nul")
        || name.strip_prefix("com").or(name.strip_prefix("lpt")).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']));
    if device { name + "_folio" } else { name }
}

/// How a file name without its ending is shown in a list: `poezdka_v_rigu` as
/// "Poezdka v rigu". A name that doesn't follow the convention was typed by a
/// person, and stays as it is.
pub fn shown(name: &str) -> String {
    let ours = name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
    let words = name.split('_').filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if !ours || words.is_empty() {
        return name.into();
    }
    words[..1].to_uppercase() + &words[1..]
}

/// `name`, or `name_2`, `name_3` and so on if it's `taken`.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.into();
    }
    let mut number = 2;
    loop {
        let ending = format!("_{number}");
        // Only ASCII can be cut anywhere, and `name` may be one that a person typed.
        let start = if name.is_ascii() { &name[..name.len().min(LONGEST - ending.len())] } else { name };
        let next = format!("{}{ending}", start.trim_end_matches('_'));
        if !taken(&next) {
            return next;
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_convention() {
        for (title, name) in [
            // The table in section 7.5
            ("Поездка в Ригу", "poezdka_v_rigu"),
            ("Щи да каша: рецепты №2", "shchi_da_kasha_retsepty_2"),
            ("Kārlis & Žanna", "karlis_zanna"),
            ("Notes 2026-12-25", "notes_2026_12_25"),
            ("日記", "folio"),
            // Every Russian letter
            ("Съешь ещё этих мягких французских булок", "sesh_eshchyo_etikh_myagkikh_frantsuzskikh_bulok"),
            ("да выпей чаю, жгучий юный ЦАПЛЯ ОБЪЁМ", "da_vypey_chayu_zhguchiy_yunyy_tsaplya_obyom"),
            // Ukrainian and Belarusian ones
            ("Її ґанок, єнот і воўк", "yiyi_ganok_yenot_i_vouk"),
            // As macOS stores them
            ("и\u{306}о\u{301}д е\u{308}ж Z\u{30c}anna", "yod_yozh_zanna"),
            ("Straße, Łódź, Ærø, İstanbul", "strasse_lodz_aero_istanbul"),
            ("Tiếng Việt", "tieng_viet"),
            ("", "folio"),
            ("  ___ -- ", "folio"),
            ("../../etc/passwd", "etc_passwd"),
            ("a:b?c*d\"e<f>g|h\\i", "a_b_c_d_e_f_g_h_i"),
            ("🔥 idea 🔥", "idea"),
        ] {
            assert_eq!(file_name(title), name, "{title}");
        }
    }

    #[test]
    fn windows_devices_and_long_names() {
        for (title, name) in [
            ("CON", "con_folio"), ("nul", "nul_folio"), ("Com1", "com1_folio"), ("LPT9.", "lpt9_folio"),
            ("com0", "com0"), ("com10", "com10"), ("con 2", "con_2"), ("console", "console"),
        ] {
            assert_eq!(file_name(title), name);
        }
        assert_eq!(file_name(&"щ".repeat(100)).len(), 60);
        // Never a `_` at the end, also after cutting
        assert_eq!(file_name(&format!("{} b", "a".repeat(59))), "a".repeat(59));
    }

    #[test]
    fn any_text_gives_a_valid_name_that_stays_the_same() {
        for start in (0..0x2_0000u32).step_by(7) {
            let text: String = (start..start + 7).filter_map(char::from_u32).collect();
            let name = file_name(&text);
            assert!(name.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_')), "{text:?} {name}");
            assert!(!name.starts_with('_') && !name.ends_with('_') && !name.contains("__") && name.len() <= 66);
            assert_eq!(file_name(&name), name);
        }
    }

    #[test]
    fn names_are_shown_tidied_only_if_they_follow_the_convention() {
        for (name, text) in [
            ("poezdka_v_rigu", "Poezdka v rigu"), ("notes_2026_12_25", "Notes 2026 12 25"), ("2_notes", "2 notes"),
            ("_a__b_", "A b"), ("Мои_заметки", "Мои_заметки"), ("my-notes", "my-notes"), ("McDonald_x", "McDonald_x"),
            ("___", "___"), ("", ""),
        ] {
            assert_eq!(shown(name), text);
        }
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let taken = ["notes", "notes_2", "мои заметки"];
        let free = |name: &str| free_name(name, |n| taken.contains(&n));
        assert_eq!(free("other"), "other");
        assert_eq!(free("notes"), "notes_3");
        assert_eq!(free("мои заметки"), "мои заметки_2");
        let long = "a".repeat(60);
        assert_eq!(free_name(&long, |n| n == long), format!("{}_2", "a".repeat(58)));
    }
}
