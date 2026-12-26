//! Searching a Folio: what counts as a match, and a search that runs in short
//! steps, so that a large Folio doesn't block the window.
//!
//! Matching is done here and not in SQLite: `LIKE` ignores upper and lower
//! case only for English letters, and gives `%` and `_` a meaning.

use std::{ops::Range, time::Duration};

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use web_time::Instant;

use crate::types::{MsgRole, SearchResult};

/// What matching ignores: upper and lower case, and the dots of `ё`, which
/// many people type as `е`. Always one char for one, so that positions in
/// the folded text are positions in the original (`İ` is two chars in lower
/// case, and only the first counts).
pub fn fold(c: char) -> char {
    match c {
        'ё' | 'Ё' => 'е',
        'а'..='я' => c,
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// `query` as it's looked for. Empty if there is nothing to look for.
pub fn term(query: &str) -> Vec<char> {
    query.trim().chars().map(fold).collect()
}

/// The bytes of `text` where `term` occurs first.
pub fn find(text: &str, term: &[char]) -> Option<Range<usize>> {
    let (&first, rest) = term.split_first()?;
    let mut chars = text.char_indices();
    while let Some((start, c)) = chars.next() {
        if fold(c) != first {
            continue;
        }
        let mut after = chars.clone();
        if rest.iter().all(|t| after.next().is_some_and(|(_, c)| fold(c) == *t)) {
            return Some(start..after.offset());
        }
    }
    None
}

/// The text around a match, on one line: up to 40 chars before and 80 after.
fn snippet(text: &str, found: Range<usize>) -> String {
    let start = text[..found.start].char_indices().rev().take(40).last().map_or(found.start, |(i, _)| i);
    let end = text[found.end..].char_indices().nth(80).map_or(text.len(), |(i, _)| found.end + i);
    let line = text[start..end].replace('\n', " ").replace('\r', "");
    let (before, after) = (if start > 0 { "..." } else { "" }, if end < text.len() { "..." } else { "" });
    format!("{before}{line}{after}")
}

/// Who a search is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchScope {
    /// The user, looking through their chats: every message, cells included.
    User,
    /// Anything whose results a model will see: notebook cells are left
    /// out, as everywhere else a model is concerned (`WireRole`).
    Model,
}

/// A search through the titles and messages of every chat in a Folio,
/// sub-chats included, the newest chat first. It has one result per chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Search {
    pub query: String,
    /// What was found so far, in its final order.
    pub results: Vec<SearchResult>,
    scope: SearchScope,
    /// The chats still to be searched, the next one last.
    chats: Vec<i64>,
    /// The chat being searched, its title, and its messages still to be read,
    /// the next one last.
    chat: (i64, String),
    msgs: Vec<i64>,
}

impl Search {
    /// Prepares a search. Nothing is read from the messages until `step`.
    pub fn start(conn: &Connection, query: &str, scope: SearchScope) -> rusqlite::Result<Self> {
        let query = query.trim().to_string();
        let chats = if query.is_empty() {
            Vec::new()
        } else {
            conn.prepare("SELECT id FROM rno_chat ORDER BY ts_created, id")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        Ok(Self { query, results: Vec::new(), scope, chats, chat: Default::default(), msgs: Vec::new() })
    }

    pub fn is_done(&self) -> bool {
        self.chats.is_empty() && self.msgs.is_empty()
    }

    /// Searches on for about `time`: at least one message, and never less
    /// than a whole one. An error ends the search, with the results so far.
    pub fn step(&mut self, conn: &Connection, time: Duration) -> rusqlite::Result<()> {
        let (start, term) = (Instant::now(), term(&self.query));
        while !self.is_done() {
            let step = if self.msgs.is_empty() { self.next_chat(conn, &term) } else { self.next_msg(conn, &term) };
            if step.is_err() {
                self.chats.clear();
                self.msgs.clear();
                return step;
            }
            if start.elapsed() >= time {
                break;
            }
        }
        Ok(())
    }

    /// Looks at the title of the next chat, and lists its messages.
    fn next_chat(&mut self, conn: &Connection, term: &[char]) -> rusqlite::Result<()> {
        let Some(id) = self.chats.pop() else { return Ok(()) };
        // It may have been deleted since the search started.
        let title: Option<Option<String>> = conn
            .prepare_cached("SELECT title FROM rno_chat WHERE id = ?1")?
            .query_row([id], |row| row.get(0))
            .optional()?;
        let Some(title) = title else { return Ok(()) };
        let title = title.unwrap_or_default().lines().next().unwrap_or_default().trim().to_string();
        if find(&title, term).is_some() {
            self.results.push(SearchResult { chat_id: id, chat_title: title.clone(), snippet: None });
        }
        self.chat = (id, title);
        // A message belongs to the chats whose talkers map it (rno_msg_map).
        self.msgs = conn
            .prepare_cached(
                "SELECT mm.msg_id FROM rno_talker t JOIN rno_msg_map mm ON mm.talker_id = t.id
                 WHERE t.chat_id = ?1 GROUP BY mm.msg_id ORDER BY min(mm.pos) DESC, mm.msg_id DESC",
            )?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(())
    }

    /// Reads the chat's next message. The first match is the chat's snippet.
    fn next_msg(&mut self, conn: &Connection, term: &[char]) -> rusqlite::Result<()> {
        let Some(id) = self.msgs.pop() else { return Ok(()) };
        let found = conn
            .prepare_cached("SELECT role, content FROM rno_msg WHERE id = ?1")?
            .query_row([id], |row| {
                if self.scope == SearchScope::Model && row.get_ref(0)?.as_str() == Ok(MsgRole::Cell.db_code()) {
                    return Ok(None);
                }
                // Anything that isn't text matches nothing.
                let text = row.get_ref(1)?.as_str().unwrap_or_default();
                Ok(find(text, term).map(|found| snippet(text, found)))
            })
            .optional()?
            .flatten();
        if found.is_some() {
            let (chat_id, chat_title) = self.chat.clone();
            match self.results.last_mut() {
                Some(result) if result.chat_id == chat_id => result.snippet = found,
                _ => self.results.push(SearchResult { chat_id, chat_title, snippet: found }),
            }
            self.msgs.clear();
        }
        Ok(())
    }
}

/// The whole search at once, for callers that may wait for it.
pub fn search_chats(conn: &Connection, query: &str, scope: SearchScope) -> rusqlite::Result<Vec<SearchResult>> {
    let mut search = Search::start(conn, query, scope)?;
    search.step(conn, Duration::MAX)?;
    Ok(search.results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, types::{Chat, ChatMsg}};

    fn folio() -> Connection {
        db::open_scratch_folio().unwrap()
    }

    fn msg(conn: &Connection, role: MsgRole, content: &str) -> i64 {
        let mut msg = ChatMsg { msg_role: role, content: content.into(), ..Default::default() };
        db::mk_msg(conn, &mut msg).unwrap();
        msg.id
    }

    /// A saved chat with these notes, seen by all its talkers.
    fn chat(conn: &Connection, title: &str, notes: &[&str]) -> Chat {
        let mut chat = Chat { title: title.into(), ..Default::default() };
        db::mk_chat(conn, &mut chat).unwrap();
        for note in notes {
            add(conn, &chat, msg(conn, MsgRole::Cell, note));
        }
        chat
    }

    fn add(conn: &Connection, chat: &Chat, msg: i64) {
        let talkers: Vec<i64> = chat.talkers.iter().map(|t| t.id).collect();
        db::add_msg(conn, chat.id, msg, &talkers).unwrap();
    }

    /// The titles of the chats found, in order.
    fn titles(conn: &Connection, query: &str) -> Vec<String> {
        search_chats(conn, query, SearchScope::User).unwrap().into_iter().map(|r| r.chat_title).collect()
    }

    fn found<'a>(text: &'a str, query: &str) -> Option<&'a str> {
        find(text, &term(query)).map(|range| &text[range])
    }

    #[test]
    fn case_and_yo_dont_matter() {
        for (text, query, expected) in [
            ("Привет, мир", "привет", Some("Привет")),
            ("привет, мир", "ПРИВЕТ", Some("привет")),
            ("Большой ПрИвЕт", "пРиВеТ", Some("ПрИвЕт")),
            ("Hello World", "hELLO wORLD", Some("Hello World")),
            ("Inforno и Привет", "inforno И прив", Some("Inforno и Прив")),
            ("Ёлка", "ёлка", Some("Ёлка")),
            ("Ёлка", "елка", Some("Ёлка")),
            ("ЕЛКА", "ёлка", Some("ЕЛКА")),
            ("всё ещё", "ВСЕ ЕЩЕ", Some("всё ещё")),
            ("Йод", "иод", None), // only ё has two spellings
            ("KĀRLIS", "kārlis", Some("KĀRLIS")),
            ("Привет", "приветы", None),
            ("перепривет", "привет", Some("привет")),
            ("aab", "ab", Some("ab")),
            ("日記です", "記", Some("記")),
            ("", "a", None),
            ("anything", "", None),
            ("anything", " \t ", None),
        ] {
            assert_eq!(found(text, query), expected, "{query:?} in {text:?}");
        }
    }

    #[test]
    fn letters_whose_lower_case_has_another_length() {
        // İ: 2 bytes, 3 in lower case. ẞ: 3 and 2. The Kelvin sign: 3 and 1.
        let letters = ["\u{130}", "\u{1E9E}", "\u{212A}"];
        assert_eq!(letters.map(|c| (c.len(), c.to_lowercase().len())), [(2, 3), (3, 2), (3, 1)]);
        assert_eq!(found("Tour: İstanbul!", "istanbul"), Some("İstanbul"));
        assert_eq!(found("Tour: istanbul!", "İSTANBUL"), Some("istanbul"));
        assert_eq!(found("STRAẞE", "straße"), Some("STRAẞE"));
        let conn = folio();
        for (i, letter) in letters.iter().enumerate() {
            let text = format!("{} needle {}", letter.repeat(300), "hay ".repeat(60));
            chat(&conn, &format!("chat {i}"), &[&text]);
        }
        let results = search_chats(&conn, "NEEDLE", SearchScope::User).unwrap();
        assert_eq!(results.len(), 3);
        for (result, letter) in results.iter().zip(letters.iter().rev()) {
            let expected = format!("...{} needle {}...", letter.repeat(39), "hay ".repeat(20).trim_end());
            assert_eq!(result.snippet.as_deref().unwrap(), expected);
        }
    }

    #[test]
    fn nothing_is_a_wildcard() {
        let conn = folio();
        for text in ["100% sure", "snake_case", r"C:\temp", "plain text", "['quote'] *star* ?"] {
            chat(&conn, text, &[]);
            chat(&conn, "note", &[text]);
        }
        for (query, expected) in [("%", "100% sure"), ("0% S", "100% sure"), ("_", "snake_case"), ("E_c", "snake_case"),
                                  ("\\", r"C:\temp"), (r":\T", r"C:\temp"), ("'", "['quote'] *star* ?"),
                                  ("*", "['quote'] *star* ?"), ("?", "['quote'] *star* ?"), ("[", "['quote'] *star* ?")] {
            assert_eq!(titles(&conn, query), ["note", expected], "{query:?}");
        }
        for query in ["%%", "s%e", "p_ain", r"\%", "%'; DROP TABLE rno_msg; --"] {
            assert!(titles(&conn, query).is_empty(), "{query:?}");
        }
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        let conn = folio();
        chat(&conn, "", &["", " ", "text"]);
        for query in ["", " ", "\n\t"] {
            for scope in [SearchScope::User, SearchScope::Model] {
                assert!(Search::start(&conn, query, scope).unwrap().is_done());
                assert!(search_chats(&conn, query, scope).unwrap().is_empty());
            }
        }
        // A phone's keyboard adds a space after each word.
        assert_eq!(titles(&conn, " TEXT ").len(), 1);
    }

    #[test]
    fn titles_and_messages_give_one_result_per_chat() {
        let conn = folio();
        chat(&conn, "Рецепты", &["ничего", "Рисовая каша", "ещё каша"]);
        chat(&conn, "Каша", &["ничего"]);
        chat(&conn, "КАША и щи\nвторая строка", &["щи да каша"]);
        chat(&conn, "Пусто\nкаша в невидимой строке", &[]);
        let results = search_chats(&conn, "каша", SearchScope::User).unwrap();
        let results: Vec<_> = results.iter().map(|r| (r.chat_title.as_str(), r.snippet.as_deref())).collect();
        assert_eq!(results, [
            ("КАША и щи", Some("щи да каша")), // the newest chat first
            ("Каша", None),
            ("Рецепты", Some("Рисовая каша")), // the first message with a match
        ]);
    }

    #[test]
    fn messages_are_searched_in_their_place_in_the_chat() {
        let conn = folio();
        let chat = chat(&conn, "", &["old needle"]);
        let first = msg(&conn, MsgRole::Cell, "moved needle");
        add(&conn, &chat, first);
        db::move_msg(&conn, chat.id, first, None).unwrap();
        let result = search_chats(&conn, "needle", SearchScope::User).unwrap();
        assert_eq!(result[0].snippet.as_deref(), Some("moved needle"));
    }

    #[test]
    fn scopes_and_unmapped_messages() {
        let conn = folio();
        let one = chat(&conn, "one", &["needle in a note"]);
        let two = chat(&conn, "two", &["needle in a note"]);
        for role in [MsgRole::User, MsgRole::Assistant] {
            add(&conn, &two, msg(&conn, role, "a needle for a model"));
        }
        chat(&conn, "Needle", &["nothing"]);
        msg(&conn, MsgRole::User, "needle nobody sees");

        let search = |scope| -> Vec<(i64, Option<String>)> {
            search_chats(&conn, "needle", scope).unwrap().into_iter()
                .filter(|r| r.chat_title != "Needle").map(|r| (r.chat_id, r.snippet)).collect()
        };
        let note = Some("needle in a note".to_string());
        assert_eq!(search(SearchScope::User), [(two.id, note.clone()), (one.id, note)]);
        assert_eq!(search(SearchScope::Model), [(two.id, Some("a needle for a model".into()))], "notes are never for a model");
        assert_eq!(titles(&conn, "needle")[0], "Needle");
        assert_eq!(search_chats(&conn, "needle", SearchScope::Model).unwrap()[0].chat_title, "Needle");
    }

    #[test]
    fn sub_chats_and_shared_messages() {
        let conn = folio();
        let parent = chat(&conn, "parent", &["nothing"]);
        let child = chat(&conn, "child", &["Глубоко внутри"]);
        let grandchild = chat(&conn, "grandchild", &[]);
        assert!(db::set_chat_parent(&conn, child.id, Some(parent.id)).unwrap());
        assert!(db::set_chat_parent(&conn, grandchild.id, Some(child.id)).unwrap());
        add(&conn, &grandchild, msg(&conn, MsgRole::User, "ещё глубже"));
        assert_eq!(titles(&conn, "ГЛУБ"), ["grandchild", "child"]);
        assert_eq!(titles(&conn, "CHILD"), ["grandchild", "child"]);
        // One message in two chats is found in both.
        let shared = msg(&conn, MsgRole::User, "общее");
        add(&conn, &parent, shared);
        add(&conn, &child, shared);
        assert_eq!(titles(&conn, "Общее"), ["child", "parent"]);
    }

    #[test]
    fn snippets_are_one_line_around_the_match() {
        let around = |text: &str, query: &str| snippet(text, find(text, &term(query)).unwrap());
        assert_eq!(around("Привет", "привет"), "Привет");
        assert_eq!(around("a\r\nнайди\nb", "НАЙДИ"), "a найди b");
        let text = format!("{}цель{}", "я".repeat(41), "ю".repeat(81));
        assert_eq!(around(&text, "цель"), format!("...{}цель{}...", "я".repeat(40), "ю".repeat(80)));
        let text = format!("{}цель{}", "я".repeat(40), "ю".repeat(80));
        assert_eq!(around(&text, "цель"), text);
    }

    #[test]
    fn short_steps_find_the_same_and_survive_changes() {
        let conn = folio();
        let chats: Vec<Chat> = (0..5).map(|i| chat(&conn, &format!("chat {i}"), &["hay", "a needle", "hay"])).collect();
        let whole = search_chats(&conn, "needle", SearchScope::User).unwrap();
        assert_eq!(whole.len(), 5);

        let mut search = Search::start(&conn, "needle", SearchScope::User).unwrap();
        let mut steps = 0;
        while !search.is_done() {
            search.step(&conn, Duration::ZERO).unwrap();
            assert_eq!(search.results[..], whole[..search.results.len()], "in order from the start");
            steps += 1;
        }
        assert_eq!((&search.results, steps), (&whole, 15), "a title or a message at a time");

        // Two chats go while the search is running, one of them half read.
        let mut search = Search::start(&conn, "needle", SearchScope::User).unwrap();
        search.step(&conn, Duration::ZERO).unwrap();
        db::delete_chat(&conn, chats[4].id).unwrap();
        db::delete_chat(&conn, chats[2].id).unwrap();
        search.step(&conn, Duration::MAX).unwrap();
        let left: Vec<i64> = search.results.iter().map(|r| r.chat_id).collect();
        assert_eq!(left, [chats[3].id, chats[1].id, chats[0].id]);
    }

    #[test]
    fn an_error_ends_the_search() {
        let conn = folio();
        chat(&conn, "needle", &["text"]);
        let mut search = Search::start(&conn, "needle", SearchScope::User).unwrap();
        conn.execute_batch("ALTER TABLE rno_msg RENAME TO gone").unwrap();
        assert!(search.step(&conn, Duration::MAX).is_err());
        assert!(search.is_done());
        assert_eq!(search.results.len(), 1, "what was found stays");
    }
}
