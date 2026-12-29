//! mununu#1144 — one scanner for the policy gates that read product code: a `#[cfg(test)]
//! mod … { … }` block is skipped by brace depth (strings, chars and comments honoured), not by
//! truncating the file at its first test attribute. Three gates truncated: `verify_auto.rs` has
//! a test module mid-file followed by product code, and that region held a direct
//! `std::env::var` the env-read gate never saw.

/// The source with every `#[cfg(test)] mod … { … }` block removed (brace-matched, strings and
/// comments skipped), so a file whose first test module sits mid-file is still scanned past it —
/// the sibling test truncates at the first `#[cfg(test)]` and missed seven sites in
/// `symbolic_bitblast.rs` that way (2026-11-20).
pub(crate) fn without_test_modules(src: &str) -> String {
    blank_test_modules(src, false)
}

/// mununu#1144 — [`without_test_modules`], but every skipped block is replaced by as many
/// newlines as it spanned, so a scanner that reports `file:line` keeps the file's numbering.
pub(crate) fn blank_test_modules_keeping_lines(src: &str) -> String {
    blank_test_modules(src, true)
}

/// What a stretch of Rust source is, as far as a gate that reads text needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Anything that is not one of the others: items, expressions, attributes, lifetimes.
    Code,
    /// A `//` comment to the end of its line, or a `/* … */` comment (nested ones included).
    Comment,
    /// A string literal. `raw` is `r"…"` / `r#"…"#` (with or without a `b` / `c` prefix): no
    /// escape is read inside it, and it ends at the quote followed by its count of `#`.
    Str { raw: bool },
    /// A character or byte literal (`'x'`, `'\''`, `b'{'`).
    Char,
}

/// One stretch of a source file: `start..end` is the whole of it (quotes and `r#` included),
/// `body` the text between the delimiters of a literal (the same range for code and comments).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) kind: Kind,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) body: (usize, usize),
}

/// mununu#1220 / #1226 — the source cut into code, comments, string literals and character
/// literals, in order and without a gap. Every scanner of this directory reads a file through
/// it, so that a quote in a comment, a brace in a raw string or an attribute quoted in a doc
/// comment is never read as code. It knows what the earlier per-gate scanners did not: raw
/// strings (the `#` count, no escapes), block comments, and a character literal whose character
/// is longer than one byte.
pub(crate) fn lex(src: &str) -> Vec<Span> {
    let b = src.as_bytes();
    let mut out: Vec<Span> = Vec::new();
    let mut code_from = 0usize;
    let mut i = 0usize;
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < b.len() {
        // `(kind, end, body)` of the token that starts at `i`, when one does.
        let token: Option<(Kind, usize, (usize, usize))> = match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
                Some((Kind::Comment, end, (i, end)))
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 1usize;
                let mut j = i + 2;
                while j < b.len() && depth > 0 {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        depth += 1;
                        j += 2;
                    } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                let end = j.min(b.len());
                Some((Kind::Comment, end, (i, end)))
            }
            b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let close = j.min(b.len());
                Some((
                    Kind::Str { raw: false },
                    (close + 1).min(b.len()),
                    (i + 1, close),
                ))
            }
            b'r' => {
                // `r"`, `r#"`, `br"`, `cr#"` — not the `r` that ends an identifier, and not a
                // raw identifier (`r#type`).
                let prefixed = i > 0 && matches!(b[i - 1], b'b' | b'c');
                let before = if prefixed {
                    i.checked_sub(2)
                } else {
                    i.checked_sub(1)
                };
                let starts_a_word = before.is_none_or(|k| !is_ident(b[k]));
                let hashes = b[i + 1..].iter().take_while(|c| **c == b'#').count();
                if starts_a_word && b.get(i + 1 + hashes) == Some(&b'"') {
                    let open = i + 1 + hashes + 1;
                    let closer = format!("\"{}", "#".repeat(hashes));
                    let close = src[open..].find(&closer).map_or(b.len(), |n| open + n);
                    Some((
                        Kind::Str { raw: true },
                        (close + closer.len()).min(b.len()),
                        (open, close),
                    ))
                } else {
                    None
                }
            }
            b'\'' => {
                let next = src[i + 1..].chars().next();
                match next {
                    Some('\\') => {
                        let mut j = i + 1;
                        while j < b.len() && b[j] != b'\'' {
                            j += if b[j] == b'\\' { 2 } else { 1 };
                        }
                        let close = j.min(b.len());
                        Some((Kind::Char, (close + 1).min(b.len()), (i + 1, close)))
                    }
                    Some(ch) if ch != '\'' && b.get(i + 1 + ch.len_utf8()) == Some(&b'\'') => {
                        let close = i + 1 + ch.len_utf8();
                        Some((Kind::Char, close + 1, (i + 1, close)))
                    }
                    // A lifetime or a loop label.
                    _ => None,
                }
            }
            _ => None,
        };
        match token {
            Some((kind, end, body)) => {
                if code_from < i {
                    out.push(Span {
                        kind: Kind::Code,
                        start: code_from,
                        end: i,
                        body: (code_from, i),
                    });
                }
                out.push(Span {
                    kind,
                    start: i,
                    end,
                    body,
                });
                code_from = end;
                i = end;
            }
            None => i += 1,
        }
    }
    if code_from < b.len() {
        out.push(Span {
            kind: Kind::Code,
            start: code_from,
            end: b.len(),
            body: (code_from, b.len()),
        });
    }
    out
}

/// One flag per byte of `src`: is it code (not a comment, not inside a literal)?
fn code_mask(src: &str) -> Vec<bool> {
    let mut mask = vec![false; src.len()];
    for span in lex(src) {
        if span.kind == Kind::Code {
            mask[span.start..span.end].fill(true);
        }
    }
    mask
}

/// Byte offset just past the brace that closes the first code `{` at or after `from`, reading
/// only the braces `mask` calls code.
fn closing_brace(src: &str, mask: &[bool], from: usize) -> usize {
    let bytes = src.as_bytes();
    let mut depth = 0i64;
    for i in from..bytes.len() {
        if !mask[i] {
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    bytes.len()
}

/// The module a `#[cfg(test)]` at `after_attr` gates, as the offset of its opening brace: the
/// next item is `mod name {` under any visibility (`pub`, `pub(crate)`, `pub(super)`,
/// `pub(in path)`). A declaration (`mod tests;`), a function, a `use` or an `impl` is not one.
fn test_module_brace(src: &str, mask: &[bool], after_attr: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    // The header is the code between the attribute and the first `{` or `;`: a `mod tests;`
    // ends at its `;`, and the braces after it belong to the next item.
    let stop = (after_attr..bytes.len()).find(|i| mask[*i] && matches!(bytes[*i], b'{' | b';'))?;
    if bytes[stop] != b'{' {
        return None;
    }
    let header: String = (after_attr..stop)
        .filter(|i| mask[*i])
        .map(|i| bytes[i] as char)
        .collect();
    let header = header.trim_start();
    let header = header
        .strip_prefix("pub")
        .map(|h| match h.trim_start().strip_prefix('(') {
            Some(h) => h.split_once(')').map_or(h, |(_, rest)| rest),
            None => h,
        })
        .unwrap_or(header)
        .trim_start();
    header
        .strip_prefix("mod")
        .is_some_and(|h| h.starts_with(char::is_whitespace))
        .then_some(stop)
}

/// mununu#1220 — the `#[cfg(…)]` attributes in code that compile their item for tests only, as
/// `(start, end)` byte ranges: `#[cfg(test)]` and `#[cfg(all(test, …))]` (a test module behind
/// a feature was read as product code). `not(test)` and `any(test, …)` are not test-only.
fn test_attributes(src: &str, mask: &[bool]) -> Vec<(usize, usize)> {
    const OPEN: &str = "#[cfg(";
    let mut out = Vec::new();
    let mut search = 0usize;
    while let Some(found) = src[search..].find(OPEN) {
        let at = search + found;
        search = at + OPEN.len();
        if !mask[at] {
            continue;
        }
        let Some(close) = src[search..].find(")]") else {
            break;
        };
        let predicate: String = src[search..search + close]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let test_only = predicate == "test"
            || predicate
                .strip_prefix("all(")
                .is_some_and(|members| top_level_members(members).any(|m| m == "test"));
        if test_only {
            out.push((at, search + close + 2));
        }
    }
    out
}

/// The members of a `cfg` list at its own depth: `test,feature="a",any(b,c)` → three.
fn top_level_members(list: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0i32;
    list.split(move |c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth == 0
    })
    .map(|m| m.trim_end_matches(')'))
}

fn blank_test_modules(src: &str, keep_lines: bool) -> String {
    let mask = code_mask(src);
    let mut out = String::with_capacity(src.len());
    let mut copied = 0usize;
    // mununu#1226 — the attribute quoted in a comment or a string gates nothing: only an
    // attribute in code is read.
    for (at, after_attr) in test_attributes(src, &mask) {
        if at < copied {
            continue;
        }
        let Some(brace) = test_module_brace(src, &mask, after_attr) else {
            continue;
        };
        let close = closing_brace(src, &mask, brace);
        out.push_str(&src[copied..at]);
        if keep_lines {
            let newlines = src[at..close].matches('\n').count();
            out.extend(std::iter::repeat_n('\n', newlines));
        }
        copied = close;
    }
    out.push_str(&src[copied..]);
    out
}

/// Byte offset just past the brace that closes the one `text` starts with.
pub(crate) fn matching_brace(text: &str) -> usize {
    closing_brace(text, &code_mask(text), 0)
}

/// One string literal of a file's non-test code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Literal {
    /// The line its opening quote is on (1-based, the file's own numbering).
    pub(crate) line: usize,
    /// The text between the quotes as the source writes it: escapes kept.
    pub(crate) text: String,
    /// A raw string: a backslash in `text` is a backslash, not an escape.
    pub(crate) raw: bool,
}

/// mununu#1220 — every string literal of a file's non-test code, in order, each with whether it
/// is raw. Test modules are blanked first with their lines kept.
pub(crate) fn literals(src: &str) -> Vec<Literal> {
    let blanked = blank_test_modules_keeping_lines(src);
    let mut out = Vec::new();
    let mut line = 1usize;
    let mut counted = 0usize;
    for span in lex(&blanked) {
        let Kind::Str { raw } = span.kind else {
            continue;
        };
        line += blanked[counted..span.start].matches('\n').count();
        counted = span.start;
        out.push(Literal {
            line,
            text: blanked[span.body.0..span.body.1].to_string(),
            raw,
        });
    }
    out
}

/// mununu#1220 — is this file a test module as a whole? Its parent declares it under
/// `#[cfg(test)]` (`#[cfg(test)] mod tests;` beside a `tests.rs` or a `tests/mod.rs`), or it
/// lies under a directory that is one. A gate over product code skips such a file the way it
/// skips an inline `#[cfg(test)] mod … { … }`.
pub(crate) fn is_test_only_file(file: &std::path::Path) -> bool {
    let mut module = file.to_path_buf();
    loop {
        let Some(dir) = module.parent() else {
            return false;
        };
        let stem = module.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        // `a/b.rs` is declared by `a/mod.rs`, `a.rs`, `a/lib.rs` or `a/main.rs`; `a/b/mod.rs`
        // is the module `b`, declared one level up.
        let (name, home) = if stem == "mod" {
            let Some(up) = dir.parent() else {
                return false;
            };
            (
                dir.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                up.to_path_buf(),
            )
        } else {
            (stem, dir.to_path_buf())
        };
        if name.is_empty() || matches!(stem, "lib" | "main") {
            return false;
        }
        let parents = [
            home.join("mod.rs"),
            home.join("lib.rs"),
            home.join("main.rs"),
            home.with_extension("rs"),
        ];
        let Some(parent) = parents.iter().find(|p| p.is_file() && **p != module) else {
            return false;
        };
        let Ok(text) = std::fs::read_to_string(parent) else {
            return false;
        };
        if declares_test_only(&text, name) {
            return true;
        }
        module = parent.clone();
    }
}

/// Does `parent` declare `mod name;` under `#[cfg(test)]`? Only an attribute in code counts.
fn declares_test_only(parent: &str, name: &str) -> bool {
    let mask = code_mask(parent);
    let bytes = parent.as_bytes();
    test_attributes(parent, &mask)
        .into_iter()
        .any(|(_, after)| {
            let Some(stop) =
                (after..bytes.len()).find(|i| mask[*i] && matches!(bytes[*i], b'{' | b';'))
            else {
                return false;
            };
            if bytes[stop] != b';' {
                return false;
            }
            let header: String = (after..stop)
                .filter(|i| mask[*i])
                .map(|i| bytes[i] as char)
                .collect();
            let mut words = header.split_whitespace().rev();
            words.next() == Some(name) && words.next() == Some("mod")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file with a test module in the middle: the product code after it is kept, the module
    /// body is dropped, and the line-keeping form keeps every line number.
    #[test]
    fn x1144_a_mid_file_test_module_is_skipped_and_the_code_after_it_kept() {
        let src = "fn a() { before(); }\n#[cfg(test)]\nmod t {\n    fn b() { inside(); }\n}\n\
                   fn c() { after(); }\n#[cfg(test)]\nfn not_a_module() { kept(); }\n";
        let stripped = without_test_modules(src);
        assert!(
            stripped.contains("before()") && stripped.contains("after()"),
            "{stripped}"
        );
        assert!(!stripped.contains("inside()"), "{stripped}");
        assert!(
            stripped.contains("kept()"),
            "an attribute on a fn is not a module"
        );
        let blanked = blank_test_modules_keeping_lines(src);
        assert_eq!(blanked.lines().count(), src.lines().count(), "{blanked}");
        let after_line = blanked
            .lines()
            .position(|l| l.contains("after()"))
            .map(|i| i + 1);
        assert_eq!(after_line, Some(6), "{blanked}");
        assert!(!blanked.contains("inside()"));
    }

    /// Braces inside strings, chars and comments do not close the module early.
    #[test]
    fn braces_in_strings_chars_and_comments_do_not_end_the_module() {
        let src = "#[cfg(test)]\nmod t {\n    const S: &str = \"}\";\n    const C: char = '}';\n    \
                   // }\n    fn b() { inside(); }\n}\nfn after() {}\n";
        let stripped = without_test_modules(src);
        assert!(!stripped.contains("inside()"), "{stripped}");
        assert!(stripped.contains("fn after()"), "{stripped}");
    }

    /// mununu#1226 — the header forms: a module under any visibility is skipped; a declaration,
    /// a function and a `use` under the attribute stay in, and so does the item after a
    /// declaration (the old reader took `mod tests;` + the next brace as one module).
    #[test]
    fn x1226_a_test_module_is_skipped_under_every_visibility_and_nothing_else_is() {
        for (attr, vis) in [
            ("#[cfg(test)]", ""),
            ("#[cfg(test)]", "pub "),
            ("#[cfg(test)]", "pub(crate) "),
            ("#[cfg(test)]", "pub(super) "),
            ("#[cfg(test)]", "pub(in crate::a) "),
            ("#[cfg(all(test, feature = \"api\"))]", ""),
            ("#[cfg(all(feature = \"api\", test))]", "pub(crate) "),
        ] {
            let src = format!(
                "fn a() {{ before(); }}\n{attr}\n{vis}mod t {{\n    fn b() {{ inside(); }}\n}}\nfn c() {{ after(); }}\n"
            );
            let stripped = without_test_modules(&src);
            assert!(
                !stripped.contains("inside()"),
                "{attr} `{vis}mod`: {stripped}"
            );
            assert!(
                stripped.contains("before()") && stripped.contains("after()"),
                "{attr} `{vis}mod`: {stripped}"
            );
        }
        for kept in [
            "#[cfg(test)]\nmod tests;\nfn product() { kept(); }\n",
            "#[cfg(test)]\npub(crate) mod tests;\nfn product() { kept(); }\n",
            "#[cfg(test)]\nfn helper() { kept(); }\n",
            "#[cfg(test)]\nuse a::b;\nfn product() { kept(); }\n",
            "#[cfg(test)]\nimpl T { fn helper() { kept(); } }\n",
            "#[cfg(test)]\nfn modest() { kept(); }\n",
            "#[cfg(not(test))]\nmod real { fn product() { kept(); } }\n",
            "#[cfg(any(test, feature = \"api\"))]\nmod real { fn product() { kept(); } }\n",
            "#[cfg(all(feature = \"api\", not(test)))]\nmod real { fn product() { kept(); } }\n",
        ] {
            assert!(without_test_modules(kept).contains("kept()"), "{kept}");
        }
    }

    /// mununu#1226 — the attribute quoted in a comment, a doc comment, a block comment, a string
    /// or a raw string gates nothing: the braces after it are product code.
    #[test]
    fn x1226_the_attribute_in_a_comment_or_a_literal_starts_no_skip() {
        for quoted in [
            "// a `#[cfg(test)]` mod t {\nfn product() { kept(); }\n",
            "/// reads `#[cfg(test)]\n/// mod t` blocks\nmod real { fn product() { kept(); } }\n",
            "/* #[cfg(test)] */ mod real { fn product() { kept(); } }\n",
            "const A: &str = \"#[cfg(test)]\";\nmod real { fn product() { kept(); } }\n",
            "const A: &str = r#\"#[cfg(test)] mod \"t\" {\"#;\nmod real { fn product() { kept(); } }\n",
        ] {
            assert!(without_test_modules(quoted).contains("kept()"), "{quoted}");
        }
    }

    /// mununu#1220 — the lexer on each literal form: what is a string, whether it is raw, and
    /// where it ends. A raw string that holds a quote used to end the literal early, and the
    /// scan then read code as text until the quotes paired up again.
    #[test]
    fn x1220_every_literal_form_is_read_whole_and_says_whether_it_is_raw() {
        let src = concat!(
            "const A: &str = \"plain \\\" quote\";\n",
            "const B: &str = r\"raw \\ backslash\";\n",
            "const C: &str = r#\"raw \"quoted\" text\"#;\n",
            "const D: &[u8] = br##\"bytes \"# still inside\"##;\n",
            "const E: &[u8] = b\"byte string\";\n",
            "const F: char = '\"';\n",
            "const G: char = '\\'';\n",
            "const H: char = '→';\n",
            "fn f<'a>(x: &'a str) -> &'a str { x }\n",
            "/* a \"quote\" in /* a nested */ block */\n",
            "// a \"quote\" in a line comment\n",
            "let r#type = var\"\";\n",
            "const Z: &str = \"last\";\n",
        );
        let found: Vec<(usize, String, bool)> = literals(src)
            .into_iter()
            .map(|l| (l.line, l.text, l.raw))
            .collect();
        assert_eq!(
            found,
            vec![
                (1, "plain \\\" quote".to_string(), false),
                (2, "raw \\ backslash".to_string(), true),
                (3, "raw \"quoted\" text".to_string(), true),
                (4, "bytes \"# still inside".to_string(), true),
                (5, "byte string".to_string(), false),
                (12, String::new(), false),
                (13, "last".to_string(), false),
            ]
        );
        // The spans cover the file without a gap, so nothing is read twice or not at all.
        let spans = lex(src);
        assert_eq!(spans.first().map(|s| s.start), Some(0));
        assert_eq!(spans.last().map(|s| s.end), Some(src.len()));
        assert!(spans.windows(2).all(|w| w[0].end == w[1].start));
    }

    /// mununu#1220 — a brace in a raw string, a block comment or a wide character literal does
    /// not close a module.
    #[test]
    fn x1220_braces_in_raw_strings_and_block_comments_do_not_end_the_module() {
        let src = "#[cfg(test)]\nmod t {\n    const S: &str = r#\"} \" }\"#;\n    /* } */\n    \
                   const C: char = '→';\n    fn b() { inside(); }\n}\nfn after() {}\n";
        let stripped = without_test_modules(src);
        assert!(!stripped.contains("inside()"), "{stripped}");
        assert!(stripped.contains("fn after()"), "{stripped}");
    }

    /// mununu#1220 — a file its parent declares under `#[cfg(test)]` is a test module as a
    /// whole; a file declared plainly, and one the attribute only mentions, are product code.
    #[test]
    fn x1220_a_file_declared_under_the_test_attribute_is_test_only() {
        assert!(declares_test_only("#[cfg(test)]\nmod tests;\n", "tests"));
        assert!(declares_test_only(
            "#[cfg(test)]\npub(crate) mod test_support;\n",
            "test_support"
        ));
        assert!(!declares_test_only("mod tests;\n", "tests"));
        assert!(!declares_test_only(
            "// #[cfg(test)]\nmod tests;\n",
            "tests"
        ));
        assert!(!declares_test_only(
            "#[cfg(test)]\nmod other;\nmod tests;\n",
            "tests"
        ));
        assert!(!declares_test_only(
            "#[cfg(test)]\nmod tests { }\nmod product;\n",
            "product"
        ));
    }
}
