use crate::context_dsl::token::Span;

#[derive(Debug, thiserror::Error)]
pub enum LexError {
    #[error("unexpected character `{ch}` at {span}")]
    UnexpectedChar { ch: char, span: Span },
    #[error("unterminated string literal at {span}")]
    UnterminatedString { span: Span },
    #[error("unterminated block comment at {span}")]
    UnterminatedComment { span: Span },
    #[error("integer literal out of range at {span}")]
    IntegerOverflow { span: Span },
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error(transparent)]
    Lex(#[from] LexError),
    #[error("unexpected end of input")]
    Eof,
    #[error("found {found} at {span}, expected {expected}")]
    UnexpectedToken {
        found: crate::context_dsl::token::TokenKind,
        expected: &'static str,
        span: Span,
    },
    #[error("duplicate declaration `{name}` at {span}")]
    DuplicateItem { name: String, span: Span },
    #[error("invalid expression at {span}: {message}")]
    InvalidExpr { span: Span, message: String },
}

#[cfg(test)]
mod tests {
    use crate::context_dsl::parser::parse;
    use crate::context_dsl::token::{Keyword, TokenKind};

    /// mununu#1361 — a parse error names the token as the user wrote it and where it is, on
    /// every surface that shows one: no `Identifier("…")`, no `Span { … }`. Fails on the
    /// parent, where the message was `unexpected token Identifier("wr_x"), expected keyword`, with no place
    /// (and the whole debug value through `codesign verify`).
    ///
    /// | the token found | reads as |
    /// |---|---|
    /// | a name | `` `wr_x` `` |
    /// | a keyword | the keyword, spelt as in a model |
    /// | a symbol | the symbol |
    /// | a number, a string | the number, the string |
    /// | the end of the text | "the end of the text" |
    #[test]
    fn x1361_a_parse_error_names_the_token_and_its_place() {
        let message = |model: &str| -> String {
            parse(model)
                .err()
                .map(|err| err.to_string())
                .unwrap_or_else(|| panic!("parsed:\n{model}"))
        };
        let in_controllable = |token: &str| {
            format!(
                "context C {{\n    automata {{\n        automaton A {{\n            controllable {{\n                {token};\n            }}\n        }}\n    }}\n}}\n"
            )
        };
        for (token, named) in [
            ("wr_x", "found `wr_x` at line 5, column 17"),
            ("state", "found the keyword `state` at line 5, column 17"),
            ("->", "found `->` at line 5, column 17"),
            ("7", "found the number `7` at line 5, column 17"),
            ("\"s\"", "found the string \"s\" at line 5, column 17"),
        ] {
            let message = message(&in_controllable(token));
            assert!(message.starts_with(named), "`{token}`: {message}");
            for internal in ["Identifier(", "Keyword(", "Symbol(", "Span {", "Integer("] {
                assert!(!message.contains(internal), "`{token}`: {message}");
            }
        }
        assert_eq!(
            message("context C {"),
            "found the end of the text at line 1, column 12, expected section keyword"
        );

        // Every keyword is spelt as the lexer reads it: the two directions share one table.
        for word in ["mu_formulas", "predicates_3v", "i64", "deadlock_traces"] {
            let keyword = Keyword::from_ident(word).expect("a keyword");
            assert_eq!(keyword.as_str(), word);
            assert_eq!(
                TokenKind::Keyword(keyword).to_string(),
                format!("the keyword `{word}`")
            );
        }
        assert_eq!(Keyword::from_ident("wr_x"), None);
    }
}
