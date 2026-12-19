//! Telling a Rhai script from a note. Running one is `inforno_core::scripting`'s.

/// Whether a note's text is a Rhai script rather than Markdown.
pub fn is_likely_rhai(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() { return false; }

    let engine = rhai::Engine::new();
    // It must compile into a valid AST AND contain at least one code-like structural element
    // This avoids identifying a single English word (like "Note") as code.
    engine.compile(text).is_ok() && (
        text.contains('=') || text.contains('(') || text.contains('{') ||
        text.contains("let ") || text.contains("fn ") || text.contains("print")
    )
}
