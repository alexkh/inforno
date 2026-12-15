use std::sync::OnceLock;
use regex::Regex;

pub enum ContentChunk<'a> {
    Markdown(&'a str),
    Code {
        lang: &'a str,
        code: &'a str,
        filepath: Option<String>,
    }
}

/// A fenced code block, found by `fenced_blocks`. Offsets are byte offsets
/// into the text that was scanned.
pub struct FencedBlock<'a> {
    /// Start of the opening fence's line, its indentation included.
    pub start: usize,
    /// Just past the closing fence, before its line break. The end of the
    /// text when the block is never closed.
    pub end: usize,
    /// Indentation of the opening fence, in bytes.
    pub open_indent: usize,
    /// Start of the closing fence's line and its indentation in bytes; None
    /// when the block is never closed.
    pub close: Option<(usize, usize)>,
    /// The first word of the info string: the language tag.
    pub lang: &'a str,
    /// The lines between the fences, without the line break before the
    /// closing fence.
    pub code: &'a str,
}

impl FencedBlock<'_> {
    /// The block as it stands in `text`, with the indentation taken off both
    /// fence lines. The code lines keep theirs.
    pub fn unindented(&self, text: &str) -> String {
        let opening = self.start + self.open_indent;
        match self.close {
            Some((line, indent)) => format!("{}{}", &text[opening..line], &text[line + indent..self.end]),
            None => text[opening..self.end].to_string(),
        }
    }
}

/// A fence line: 3 or more backticks or tildes, after any indentation.
struct Fence<'a> {
    ch: char,
    len: usize,
    indent: usize,
    /// What follows the fence on its line: the info string of an opening fence.
    rest: &'a str,
}

fn parse_fence(line: &str) -> Option<Fence<'_>> {
    let body = line.trim_start_matches(|c| c == ' ' || c == '\t');
    let indent = line.len() - body.len();
    let ch = body.chars().next().filter(|&c| c == '`' || c == '~')?;
    let len = body.len() - body.trim_start_matches(ch).len();
    (len >= 3).then(|| Fence { ch, len, indent, rest: &body[len..] })
}

/// `line` without its line break (`\n` or `\r\n`).
fn strip_line_break(line: &str) -> &str {
    match line.strip_suffix('\n') {
        Some(l) => l.strip_suffix('\r').unwrap_or(l),
        None => line,
    }
}

/// Finds the fenced code blocks in markdown, as CommonMark does, except
/// that a fence may be indented any amount (LLMs indent fences inside list
/// items). A block opens on 3 or more backticks or tildes, and closes only
/// on a line of the same character, at least as many of them, and nothing
/// else. So a ```` block can hold ``` blocks, and a ~~~ block can hold
/// either. The info string of a backtick fence can't contain a backtick (a
/// line like ```` ``` x``` ```` is inline code). A block that is never
/// closed runs to the end of the text.
pub fn fenced_blocks(text: &str) -> Vec<FencedBlock<'_>> {
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, strip_line_break(line)))
        })
        .collect();

    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (start, line) = lines[i];
        i += 1;
        let Some(open) = parse_fence(line) else { continue };
        if open.ch == '`' && open.rest.contains('`') {
            continue;
        }
        let lang = open.rest.split_whitespace().next().unwrap_or("");
        let code_start = lines.get(i).map_or(text.len(), |&(offset, _)| offset);

        let mut close = None;
        while i < lines.len() {
            let (line_start, line) = lines[i];
            i += 1;
            if let Some(fence) = parse_fence(line) {
                if fence.ch == open.ch && fence.len >= open.len && fence.rest.trim().is_empty() {
                    close = Some((line_start, fence.indent, line_start + line.len()));
                    break;
                }
            }
        }

        blocks.push(match close {
            Some((line_start, indent, line_end)) => FencedBlock {
                start,
                end: line_end,
                open_indent: open.indent,
                close: Some((line_start, indent)),
                lang,
                code: strip_line_break(&text[code_start..line_start]),
            },
            None => FencedBlock {
                start,
                end: text.len(),
                open_indent: open.indent,
                close: None,
                lang,
                code: &text[code_start..],
            },
        });
    }
    blocks
}

pub fn parse_chunks(text: &str) -> Vec<ContentChunk<'_>> {
    static RE_FILEPATH: OnceLock<Regex> = OnceLock::new();
    static RE_INNER_FILE: OnceLock<Regex> = OnceLock::new();

    // Broadened regex: Matches strings ending in ".rs" ANYWHERE in the text.
    let re_filepath = RE_FILEPATH.get_or_init(|| {
        Regex::new(r"(?i)([a-z0-9_/\.\-]+\.[a-z]+)").unwrap()
    });

    // Specifically targets filenames embedded directly inside the code block
    let re_inner_file = RE_INNER_FILE.get_or_init(|| {
        Regex::new(r"(?im)(?:^[ \t]*(?://|/\*|#)?[ \t]*(?:---[ \t]*(?:File:)?[ \t]*|File:[ \t]*|<{4,}(?:[ \tA-Z]*))[ \t]*([a-z0-9_/\.\-]+\.[a-z]+)[ \t]*(?:---|\*/)?)|(?:^[ \t]*(?://|/\*|#)?[ \t]*([a-z0-9_/\.\-]+\.[a-z]+)[ \t]*(?:---|\*/)?(?:\r?\n[ \t]*)+<{4,})").unwrap()
    });

    let mut chunks = Vec::new();
    let mut last_end = 0;

    // NEW: State variable to remember the filename across multiple code blocks
    let mut current_filepath: Option<String> = None;

    for block in fenced_blocks(text) {
        // A block that is never closed (a reply still streaming, typically)
        // runs to the end: it and everything after it stay markdown, for
        // egui_commonmark to draw.
        if block.close.is_none() {
            break;
        }

        if block.start > last_end {
            let md_text = &text[last_end..block.start];
            chunks.push(ContentChunk::Markdown(md_text));

            // Search the entire markdown chunk for filepaths
            let mut found_in_chunk = None;
            for path_caps in re_filepath.captures_iter(md_text) {
                if let Some(m) = path_caps.get(1) {
                    found_in_chunk = Some(m.as_str().to_string());
                }
            }

            // If we found a filename in this intermediate text, update our active tracker.
            // If we didn't, `current_filepath` retains whatever file it was already tracking!
            if found_in_chunk.is_some() {
                current_filepath = found_in_chunk;
            }
        }

        // --- Extract filename if it was written inside the code block ---
        if let Some(inner_caps) = re_inner_file.captures(block.code) {
            if let Some(m) = inner_caps.get(1).or_else(|| inner_caps.get(2)) {
                current_filepath = Some(m.as_str().to_string());
            }
        }

        chunks.push(ContentChunk::Code {
            lang: block.lang,
            code: block.code,
            filepath: current_filepath.clone(),
        });

        // The next chunk starts after the closing fence's line break
        let rest = &text[block.end..];
        let line_break = if rest.starts_with("\r\n") { 2 } else if rest.starts_with('\n') { 1 } else { 0 };
        last_end = block.end + line_break;
    }

    if last_end < text.len() {
        chunks.push(ContentChunk::Markdown(&text[last_end..]));
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chunks as (kind, lang, text): "md" or "code".
    fn chunks(text: &str) -> Vec<(&'static str, &str, &str)> {
        parse_chunks(text)
            .into_iter()
            .map(|c| match c {
                ContentChunk::Markdown(md) => ("md", "", md),
                ContentChunk::Code { lang, code, .. } => ("code", lang, code),
            })
            .collect()
    }

    #[test]
    fn four_backticks_hold_three() {
        let text = "Before\n````markdown\n# Title\n```rust\nfn main() {}\n```\nafter\n````\nAfter\n";
        assert_eq!(chunks(text), vec![
            ("md", "", "Before\n"),
            ("code", "markdown", "# Title\n```rust\nfn main() {}\n```\nafter"),
            ("md", "", "After\n"),
        ]);
    }

    #[test]
    fn a_longer_fence_closes_a_shorter_one() {
        assert_eq!(chunks("```\na\n`````\nb"), vec![("code", "", "a"), ("md", "", "b")]);
    }

    #[test]
    fn tildes_hold_backticks() {
        let text = "~~~md\n```js\nx\n```\n~~~\n";
        assert_eq!(chunks(text), vec![("code", "md", "```js\nx\n```")]);
    }

    #[test]
    fn a_fence_closes_only_on_its_own_character() {
        let text = "```\na\n~~~\nb\n```\n";
        assert_eq!(chunks(text), vec![("code", "", "a\n~~~\nb")]);
    }

    #[test]
    fn a_closing_fence_has_no_info_string() {
        let text = "````md\n````rust\nx\n````\n";
        // The second line opens nothing: it's code, and the fourth line closes.
        assert_eq!(chunks(text), vec![("code", "md", "````rust\nx")]);
    }

    #[test]
    fn backticks_in_the_info_string_are_inline_code() {
        let text = "``` a ` b\nnot code\n";
        assert_eq!(chunks(text), vec![("md", "", text)]);
    }

    #[test]
    fn an_unclosed_fence_stays_markdown() {
        let text = "Here:\n```rust\nfn main() {";
        assert_eq!(chunks(text), vec![("md", "", text)]);
        // ...and so does what follows an unclosed block inside it
        let text = "```py\nx\n```\nthen\n````md\n```\n";
        assert_eq!(chunks(text), vec![("code", "py", "x"), ("md", "", "then\n````md\n```\n")]);
    }

    #[test]
    fn indented_fences_and_crlf() {
        let text = "1. Step\r\n   ```bash\r\n   ls\r\n   ```\r\n2. Next\r\n";
        assert_eq!(chunks(text), vec![
            ("md", "", "1. Step\r\n"),
            ("code", "bash", "   ls"),
            ("md", "", "2. Next\r\n"),
        ]);
    }

    #[test]
    fn empty_blocks_and_info_strings() {
        assert_eq!(chunks("```\n```\n"), vec![("code", "", "")]);
        assert_eq!(chunks("```rust title=\"x\"\nfn f() {}\n```"), vec![("code", "rust", "fn f() {}")]);
    }

    #[test]
    fn unindented_takes_the_indentation_off_the_fences_only() {
        let text = "  ````md\n  ```rust\n  x\n  ```\n   ````\nafter";
        let blocks = fenced_blocks(text);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].unindented(text), "````md\n  ```rust\n  x\n  ```\n````");
        assert_eq!(&text[blocks[0].end..], "\nafter");
    }

    #[test]
    fn the_file_path_comes_from_the_text_before() {
        let text = "/inforno/dev/x/src/lib.rs\n````rust\n```\ninner\n```\n````\n";
        let chunks = parse_chunks(text);
        assert!(matches!(&chunks[1], ContentChunk::Code { filepath: Some(p), .. } if p == "/inforno/dev/x/src/lib.rs"));
    }
}
