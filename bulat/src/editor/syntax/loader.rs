use rhai::{Engine, Scope, Map};
use regex::Regex;
use super::{Syntax, DynamicRule, TokenType};
use std::collections::BTreeSet;
use std::path::Path;

pub fn load_syntax_plugin(script_path: &Path) -> Result<Syntax, Box<dyn std::error::Error>> {
    let mut engine = Engine::new();
    engine.set_max_operations(5000); // Prevent infinite loops in user scripts

    let script = std::fs::read_to_string(script_path)?;
    let result: Map = engine.eval_with_scope(&mut Scope::new(), &script)?;

    // Safely leak the language string so it satisfies the &'static str requirement
    // (This is standard practice for plugin names loaded once at startup)
    let lang_string = text(&result, "language")?;
    let language: &'static str = Box::leak(lang_string.into_boxed_str());

    // A plugin that leaves something out is an error to report, never a
    // panic: the file is the user's to edit.
    let raw_rules = result
        .get("rules")
        .and_then(|rules| rules.clone().into_array().ok())
        .ok_or("`rules` is missing or isn't an array")?;
    let mut dynamic_rules = Vec::new();

    for (n, rule_val) in raw_rules.into_iter().enumerate() {
        let rule_map = rule_val
            .try_cast::<Map>()
            .ok_or_else(|| format!("rule {n} isn't a map"))?;
        let token_str = text(&rule_map, "token").map_err(|e| format!("rule {n}: {e}"))?;
        let pattern = text(&rule_map, "regex").map_err(|e| format!("rule {n}: {e}"))?;

        // --- NEW: Safely extract the optional followed_by field ---
        let followed_by = rule_map
            .get("followed_by")
            .and_then(|val| val.clone().into_string().ok());

        let token_type = match token_str.as_str() {
            "keyword" => TokenType::Keyword,
            "type" => TokenType::Type,
            "special" => TokenType::Special,
            "string" => TokenType::Str('"'),
            "comment" => TokenType::Comment(false),
            "numeric" => TokenType::Numeric(false),
            "punctuation" => TokenType::Punctuation(' '),
            "function" => TokenType::Function, // <-- Make sure this is here!
            _ => TokenType::Literal,
        };

        let regex = Regex::new(&format!("^({})", pattern))?;

        dynamic_rules.push(DynamicRule {
            token_type,
            pattern,
            regex,
            followed_by, // <-- Add it to the struct
        });
    }

    Ok(Syntax {
        language,
        case_sensitive: true,
        comment: "//",
        comment_multiline: ["/*", "*/"],
        hyperlinks: BTreeSet::new(),
        keywords: BTreeSet::new(),
        types: BTreeSet::new(),
        special: BTreeSet::new(),
        dynamic_rules: Some(dynamic_rules),
        native_parser: None,
    })
}

/// The string a plugin's script set at `key`.
fn text(map: &Map, key: &str) -> Result<String, String> {
    map.get(key)
        .and_then(|value| value.clone().into_string().ok())
        .ok_or_else(|| format!("`{key}` is missing or isn't a string"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loads `script` as a plugin file, and returns the error if it fails.
    fn load(name: &str, script: &str) -> Option<String> {
        let path = std::env::temp_dir().join(format!("bulat_{}_{name}.rhai", std::process::id()));
        std::fs::write(&path, script).unwrap();
        let result = load_syntax_plugin(&path);
        let _ = std::fs::remove_file(&path);
        result.err().map(|e| e.to_string())
    }

    #[test]
    fn a_plugin_loads_and_a_broken_one_is_an_error() {
        let good = r##"#{ language: "x", rules: [#{ token: "keyword", regex: "fn|let" }] }"##;
        assert_eq!(load("good", good), None);
        for (name, script, says) in [
            ("no_language", r##"#{ rules: [] }"##, "`language`"),
            ("no_rules", r##"#{ language: "x" }"##, "`rules`"),
            ("rules_not_array", r##"#{ language: "x", rules: 1 }"##, "`rules`"),
            ("rule_not_map", r##"#{ language: "x", rules: [1] }"##, "rule 0"),
            ("no_regex", r##"#{ language: "x", rules: [#{ token: "type" }] }"##, "`regex`"),
            ("token_not_string", r##"#{ language: "x", rules: [#{ token: 1, regex: "a" }] }"##, "`token`"),
            ("bad_regex", r##"#{ language: "x", rules: [#{ token: "type", regex: "(" }] }"##, "regex"),
            ("not_a_map", "42", ""),
        ] {
            let error = load(name, script).unwrap_or_else(|| panic!("{name} loaded"));
            assert!(error.contains(says), "{name}: {error}");
        }
    }
}