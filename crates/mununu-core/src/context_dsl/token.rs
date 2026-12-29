use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: u32,
    pub column: u32,
}

impl Span {
    pub const fn new(start: usize, end: usize, line: u32, column: u32) -> Self {
        Self {
            start,
            end,
            line,
            column,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Keyword {
    Context,
    Alphabet,
    Constants,
    Ranges,
    Automata,
    Controllers,
    Composition,
    MuFormulas,
    Label,
    Const,
    Range,
    Automaton,
    Controller,
    Meta,
    Id,
    Comment,
    Parameters,
    Param,
    In,
    Variables,
    Var,
    Controllable,
    Internal,
    States,
    State,
    StateGroups,
    Group,
    Predicates,
    Predicate,
    Wildcard,
    Initial,
    Vars,
    Valuations,
    Transitions,
    Transition,
    On,
    Epsilon,
    Guard,
    Effects,
    Source,
    Satisfying,
    Export,
    Members,
    Over,
    All,
    Formula,
    Body,
    Bool,
    I64,
    Synchronous,
    Asynchronous,
    Superset,
    Minimize,
    Diagnostics,
    Counterexample,
    DeadlockTraces,
    MaxCounterTraces,
    ProofObligations,
    True,
    False,
    // Per-state 3-valued (Kleene) predicate block: `predicates_3v { p = unknown; }`
    Predicates3v,
    // Enum types
    Enums, // "enums" section keyword
    Enum,  // "enum" declaration keyword
    // Formula syntax markers
    Ltl,  // Explicit LTL syntax marker
    Eltl, // LTL syntax, some-path (branching) reading
    Mu,   // Explicit μ-calculus syntax marker (optional, for clarity)
          // Note: LTL operators (G, F, X, U, W, R) are not DSL keywords
          // because they can be used as identifiers. The LTL parser recognizes
          // them directly from raw strings.
}

/// Every keyword with its spelling: the one table [`Keyword::from_ident`] reads a word from and
/// [`Keyword::as_str`] writes one back with, so a message spells a keyword as the user wrote it.
/// LTL operators are not keywords: the LTL parser recognises them.
const KEYWORDS: &[(&str, Keyword)] = &[
    ("context", Keyword::Context),
    ("alphabet", Keyword::Alphabet),
    ("constants", Keyword::Constants),
    ("ranges", Keyword::Ranges),
    ("automata", Keyword::Automata),
    ("controllers", Keyword::Controllers),
    ("composition", Keyword::Composition),
    ("mu_formulas", Keyword::MuFormulas),
    ("label", Keyword::Label),
    ("const", Keyword::Const),
    ("range", Keyword::Range),
    ("automaton", Keyword::Automaton),
    ("controller", Keyword::Controller),
    ("meta", Keyword::Meta),
    ("id", Keyword::Id),
    ("comment", Keyword::Comment),
    ("parameters", Keyword::Parameters),
    ("param", Keyword::Param),
    ("in", Keyword::In),
    ("variables", Keyword::Variables),
    ("var", Keyword::Var),
    ("controllable", Keyword::Controllable),
    ("internal", Keyword::Internal),
    ("states", Keyword::States),
    ("state", Keyword::State),
    ("state_groups", Keyword::StateGroups),
    ("group", Keyword::Group),
    ("predicates", Keyword::Predicates),
    ("predicate", Keyword::Predicate),
    ("wildcard", Keyword::Wildcard),
    ("initial", Keyword::Initial),
    ("vars", Keyword::Vars),
    ("valuations", Keyword::Valuations),
    ("predicates_3v", Keyword::Predicates3v),
    ("transitions", Keyword::Transitions),
    ("transition", Keyword::Transition),
    ("on", Keyword::On),
    ("epsilon", Keyword::Epsilon),
    ("guard", Keyword::Guard),
    ("effects", Keyword::Effects),
    ("source", Keyword::Source),
    ("satisfying", Keyword::Satisfying),
    ("export", Keyword::Export),
    ("members", Keyword::Members),
    ("over", Keyword::Over),
    ("all", Keyword::All),
    ("formula", Keyword::Formula),
    ("body", Keyword::Body),
    ("bool", Keyword::Bool),
    ("i64", Keyword::I64),
    ("synchronous", Keyword::Synchronous),
    ("asynchronous", Keyword::Asynchronous),
    ("superset", Keyword::Superset),
    ("minimize", Keyword::Minimize),
    ("diagnostics", Keyword::Diagnostics),
    ("counterexample", Keyword::Counterexample),
    ("deadlock_traces", Keyword::DeadlockTraces),
    ("max_counter_traces", Keyword::MaxCounterTraces),
    ("proof_obligations", Keyword::ProofObligations),
    ("true", Keyword::True),
    ("false", Keyword::False),
    ("enums", Keyword::Enums),
    ("enum", Keyword::Enum),
    ("ltl", Keyword::Ltl),
    ("eltl", Keyword::Eltl),
    ("mu", Keyword::Mu),
];

impl Keyword {
    pub fn from_ident(ident: &str) -> Option<Self> {
        KEYWORDS
            .iter()
            .find(|(spelling, _)| *spelling == ident)
            .map(|(_, keyword)| *keyword)
    }

    /// The keyword as it is written in a model.
    pub fn as_str(self) -> &'static str {
        KEYWORDS
            .iter()
            .find(|(_, keyword)| *keyword == self)
            .map_or("keyword", |(spelling, _)| spelling)
    }
}

/// A token as a message names it: the user's own text, never the parser's type for it.
impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenKind::Identifier(name) => write!(f, "`{name}`"),
            TokenKind::Integer(value) => write!(f, "the number `{value}`"),
            TokenKind::String(text) => write!(f, "the string \"{text}\""),
            TokenKind::Keyword(keyword) => write!(f, "the keyword `{}`", keyword.as_str()),
            TokenKind::Symbol(symbol) => write!(f, "`{symbol}`"),
            TokenKind::Eof => write!(f, "the end of the text"),
        }
    }
}

/// Where a token is, as a message says it: the line and the column an editor shows. The lexer
/// counts lines from 1 and columns from 0, so the column is one more than the field.
impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column + 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Symbol {
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Semicolon,
    Assign,
    Arrow,
    RangeInclusive,
    Dot,
    Colon,
    Percent,
    Plus,
    Minus,
    Star,
    Slash,
    AmpAmp,
    PipePipe,
    /// mununu#570 — `|`, the ALTERNATION separator in a transition label list
    /// (`on a | b`), as distinct from the comma form, which is a synchronisation vector.
    Pipe,
    Bang,
    EqEq,
    NotEq,
    Lt,
    Lte,
    Gt,
    Gte,
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Symbol::*;
        let text = match self {
            LBrace => "{",
            RBrace => "}",
            LParen => "(",
            RParen => ")",
            LBracket => "[",
            RBracket => "]",
            Comma => ",",
            Semicolon => ";",
            Assign => "=",
            Arrow => "->",
            RangeInclusive => "..=",
            Dot => ".",
            Colon => ":",
            Percent => "%",
            Plus => "+",
            Minus => "-",
            Star => "*",
            Slash => "/",
            AmpAmp => "&&",
            PipePipe => "||",
            Pipe => "|",
            Bang => "!",
            EqEq => "==",
            NotEq => "!=",
            Lt => "<",
            Lte => "<=",
            Gt => ">",
            Gte => ">=",
        };
        write!(f, "{text}")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Identifier(String),
    Integer(i64),
    String(String),
    Keyword(Keyword),
    Symbol(Symbol),
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

impl Token {
    pub fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ltl_keyword_parsing() {
        // Note: LTL operators (G, F, X, U, W, R) are NOT DSL keywords
        // because they can be used as identifiers (e.g., formula names, label names).
        // The LTL parser recognizes them directly from raw strings.

        // Verify LTL operators are NOT keywords (they should be identifiers)
        assert_eq!(Keyword::from_ident("G"), None);
        assert_eq!(Keyword::from_ident("F"), None);
        assert_eq!(Keyword::from_ident("X"), None);
        assert_eq!(Keyword::from_ident("U"), None);
        assert_eq!(Keyword::from_ident("W"), None);
        assert_eq!(Keyword::from_ident("R"), None);

        // Word keywords are also NOT DSL keywords
        assert_eq!(Keyword::from_ident("always"), None);
        assert_eq!(Keyword::from_ident("eventually"), None);
        assert_eq!(Keyword::from_ident("next"), None);
        assert_eq!(Keyword::from_ident("until"), None);
        assert_eq!(Keyword::from_ident("weak_until"), None);
        assert_eq!(Keyword::from_ident("release"), None);
    }
}
