//! The naming rule (design doc §3): names that become file names are
//! lowercase ASCII letters, digits and underscores, 1 to 32 characters.

/// Longest app, binary or locker name.
pub const MAX_NAME_LEN: usize = 32;

/// Whether `name` may be used as an app, binary or locker name.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `vault` has one of the forms the daemon hands out: the 64 hex
/// digits of a key fingerprint, `pkg_<app>` for a package manifest, or
/// `test_<app>` for Milestone 1's test identity.
pub fn is_valid_vault_name(vault: &str) -> bool {
    if vault.len() == 64 {
        return vault
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    }
    for prefix in ["pkg_", "test_"] {
        if let Some(app) = vault.strip_prefix(prefix) {
            return is_valid_name(app);
        }
    }
    false
}

/// General-purpose interpreters, and the dynamic loader, which run whatever
/// code they're handed (§5). Every script run by one would share its
/// identity, so none can be an app: a statement for one would protect
/// nothing while reporting full protection.
///
/// A guard against an honest mistake, not a boundary. Only names that
/// clearly belong to an interpreter are listed, so a real app called, say,
/// `dash` or `fish` isn't refused for a shell's name. And no list can name
/// the general case, an app that runs code from places the user can write
/// to (plugins, scripts in the home folder), which a statement can't vouch
/// for either (§5).
pub const INTERPRETERS: &[&str] = &[
    "python", "pypy", "perl", "ruby", "node", "nodejs", "deno", "php", "lua", "luajit", "java",
    "tclsh", "rscript", "guile", "pwsh", "sh", "bash", "zsh", "ksh", "mksh", "csh", "tcsh",
    "busybox",
];

/// Whether an executable named `file_name` is an interpreter (see
/// [`INTERPRETERS`]): a listed name, optionally followed by a version
/// (`python3`, `python3.12`, `lua5.4`, `luajit-2.1`), ignoring case; or the
/// dynamic loader (`ld-linux-x86-64.so.2`, `ld-musl-x86_64.so.1`, `ld.so`),
/// which runs any program given to it.
pub fn is_interpreter(file_name: &str) -> bool {
    let name = file_name.to_ascii_lowercase();
    if name.starts_with("ld-linux") || name.starts_with("ld-musl") || name == "ld.so" {
        return true;
    }
    let version = |rest: &str| {
        let rest = rest.strip_prefix(['.', '-']).unwrap_or(rest);
        rest.starts_with(|c: char| c.is_ascii_digit())
            && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    };
    INTERPRETERS.iter().any(|base| {
        name.strip_prefix(base)
            .is_some_and(|rest| rest.is_empty() || version(rest))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreters() {
        for name in [
            "python", "python3", "python3.12", "pypy3", "perl", "perl5.38.2", "ruby3.3", "node",
            "nodejs", "php8.3", "lua5.4", "luajit-2.1", "java", "Rscript", "sh", "bash", "zsh",
            "busybox", "ld-linux-x86-64.so.2", "ld-musl-x86_64.so.1", "ld.so",
        ] {
            assert!(is_interpreter(name), "{name}");
        }
        // Real apps, including some that merely start like an interpreter.
        for name in [
            "inforno", "autorno", "vaultorno", "dash", "fish", "javac", "nodemon", "shred",
            "bashful", "python3-config", "perldoc", "rubygems", "ld", "lddtree", "pythonista",
        ] {
            assert!(!is_interpreter(name), "{name}");
        }
    }

    #[test]
    fn names() {
        assert!(is_valid_name("api_keys"));
        assert!(is_valid_name("a"));
        assert!(is_valid_name(&"x".repeat(32)));
        assert!(!is_valid_name(""));
        assert!(!is_valid_name(&"x".repeat(33)));
        assert!(!is_valid_name("api-keys"));
        assert!(!is_valid_name("Api_keys"));
        assert!(!is_valid_name("api.keys"));
        assert!(!is_valid_name("../etc"));
        assert!(!is_valid_name("ключ"));
    }

    #[test]
    fn vault_names() {
        assert!(is_valid_vault_name(&"ab".repeat(32)));
        assert!(!is_valid_vault_name(&"AB".repeat(32)));
        assert!(is_valid_vault_name("pkg_inforno"));
        assert!(is_valid_vault_name("test_inforno"));
        assert!(!is_valid_vault_name("test_"));
        assert!(!is_valid_vault_name("inforno"));
        assert!(!is_valid_vault_name("pkg_../x"));
    }
}
