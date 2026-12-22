//! Every error of the lexer and the parser: one table of codes, titles and messages.

macro_rules! errors {
    ($($(#[$doc:meta])* $code:ident = $number:literal, $title:literal { $($problem:ident: $message:literal,)* })*) => {
        /// Every syntax error, `R0001` to `R0099`. A code keeps its meaning for ever: a new error gets a new
        /// one, and one that goes away leaves its number unused.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Code {
            $($(#[$doc])* $code,)*
        }

        impl Code {
            pub const ALL: &[Code] = &[$(Code::$code,)*];

            /// As it is shown and searched for: `R0010`.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Code::$code => $number,)*
                }
            }

            /// What is wrong, in general.
            pub fn title(self) -> &'static str {
                match self {
                    $(Code::$code => $title,)*
                }
            }

            /// Every message an error with this code can have.
            pub fn messages(self) -> &'static [&'static str] {
                match self {
                    $(Code::$code => &[$($message,)*],)*
                }
            }
        }

        /// One way to be wrong: a message and its code. The lexer and the parser can only report one of
        /// these, so an error can't be without a code.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum Problem {
            $($($problem,)*)*
        }

        impl Problem {
            pub(super) const fn code(self) -> Code {
                match self {
                    $($(Problem::$problem => Code::$code,)*)*
                }
            }

            pub(super) const fn message(self) -> &'static str {
                match self {
                    $($(Problem::$problem => $message,)*)*
                }
            }
        }
    };
}

errors! {
    // The file and its characters.
    NotUtf8 = "R0001", "a file isn't UTF-8 text" {
        NotUtf8: "not UTF-8 text",
    }
    UnexpectedCharacter = "R0003", "a character that no token has" {
        UnexpectedCharacter: "unexpected character",
    }
    TextDirection = "R0004", "an invisible character changes the direction of text" {
        DirectionInString: "invisible text-direction character: write it as `\\u{…}`",
        DirectionInComment: "invisible text-direction character",
    }
    OpenComment = "R0005", "a block comment isn't closed" {
        OpenComment: "unterminated block comment",
    }
    // Strings.
    OpenString = "R0010", "a string isn't closed on its line" {
        OpenString: "unterminated string",
    }
    ReservedPrefix = "R0011", "a string with something before its quote" {
        ReservedPrefix: "reserved string prefix",
    }
    UnknownEscape = "R0012", "a `\\` with something after it that is no escape" {
        UnknownEscape: "unknown escape",
    }
    MalformedEscape = "R0013", "an escape by number isn't written as rok reads it" {
        TwoHexDigits: "expected two hex digits after `\\x`",
        BraceAfterU: "expected `{` after `\\u`",
        OpenBraces: "expected hex digits and a `}` after `\\u{`",
        SixHexDigits: "`\\u{…}` takes one to six hex digits",
    }
    NoSuchCharacter = "R0014", "an escape's number is no character it can stand for" {
        AboveAscii: "`\\x` goes up to 7F: use `\\u{…}`",
        Surrogate: "a surrogate, D800 to DFFF, is not a character",
        AboveUnicode: "`\\u{…}` goes up to 10FFFF",
    }
    CharacterLiteral = "R0015", "a character literal doesn't hold one character" {
        EmptyCharacter: "expected one character between the quotes: a quote is written `'\\''`",
        ManyCharacters: "more than one character: a text has `\"` around it",
        OpenCharacter: "unterminated character literal",
    }
    FormatString = "R0016", "something in an f-string that can't be there" {
        LoneBrace: "a `}` in the text of an f-string is written `}}`",
        CommentInBraces: "the braces of an f-string hold no comment",
    }
    // Something else is where a part of the program should be.
    ExpectedItem = "R0020", "something between items that isn't one" {
        ExpectedItem: "expected an item: `fn`, `struct` or `enum`",
    }
    ExpectedName = "R0021", "a name is missing" {
        FunctionName: "expected a function name",
        ParameterName: "expected a parameter name",
        StructName: "expected a struct name",
        EnumName: "expected an enum name",
        CaseName: "expected the name of a case",
        VariableName: "expected a name",
        FieldName: "expected a field name",
    }
    ExpectedType = "R0022", "a type is missing" {
        ExpectedType: "expected a type",
        TypeBeforeContract: "expected a type between `->` and the contract",
    }
    ExpectedStatement = "R0023", "something in a block that starts no statement" {
        ExpectedStatement: "expected a statement",
    }
    ExpectedExpression = "R0024", "an expression is missing" {
        ExpectedExpression: "expected an expression",
        ExpectedCondition: "expected a condition",
    }
    ExpectedElement = "R0025", "something in a list that can't be in it" {
        ExpectedParameter: "expected a parameter",
        ExpectedField: "expected a field",
        ExpectedCase: "expected a case",
        ExpectedPart: "expected a part of the case: its name, `:` and its type",
        ExpectedArgument: "expected an argument",
    }
    ReservedWord = "R0026", "a reserved word is used as a name" {
        ReservedWord: "this word is reserved: take another name, or put a `_` after it",
    }
    // Punctuation.
    MissingSemicolon = "R0030", "a statement doesn't end with `;`" {
        MissingSemicolon: "expected `;`",
    }
    MissingComma = "R0031", "no `,` between two elements of a list" {
        MissingComma: "expected `,`",
    }
    MissingColon = "R0032", "no `:` between a name and its type" {
        MissingColon: "expected `:`",
        UnnamedPart: "each part of a case has a name before its type: `number: i64`",
    }
    MissingOpen = "R0033", "a list or a block doesn't start with its bracket" {
        MissingLParen: "expected `(`",
        MissingLBrace: "expected `{`",
        MissingBody: "expected a function body",
    }
    MissingClose = "R0034", "a bracket isn't closed" {
        MissingRParen: "expected `)`",
        MissingRBracket: "expected `]`",
        MissingRBrace: "expected `}`",
        MissingCommaOrRBracket: "expected `,` or `]`",
        MissingRBracketOrSemi: "expected `]` or `;`",
    }
    // Code that rok can't read as it is.
    BareStructLiteral = "R0040", "a struct literal in a condition without parentheses" {
        BareStructLiteral: "a struct literal in a condition needs parentheses around it: `{` starts the body",
    }
    TooDeep = "R0041", "code is nested more than 256 levels deep" {
        TooDeep: "nested too deeply",
    }
    WhenArm = "R0042", "an arm of a `when` isn't written as rok reads it" {
        ExpectedPattern: "expected a pattern: a case, a name, `_`, a number, `true`, `false` or `none`",
        MissingArrow: "expected `->` between an arm's pattern or condition and its value",
        FatArrow: "an arm has `->` before its value, not `=>`",
        ArmSeparator: "an arm ends with its line: put nothing after it, and the next one on a line of its own",
        ArmOperator: "an arm can't begin with an operator, which goes on with the line above: put parentheses around it",
        LeadingPipe: "no `|` before the first pattern of an arm: it goes between two",
        ArmGoesOn: "a second `->` in one arm: a line that begins with an operator goes on with the one above",
        AnyArm: "`else` takes what is left, not `_`",
        ArmAfterElse: "nothing comes after the `else` of a `when`: it takes all that is left",
        MissingElse: "a `when` without a value needs an `else`: no condition may hold",
    }
    MatchExpr = "R0043", "`match`, which rok writes `when`" {
        MatchExpr: "rok has no `match`: write `when x { … }`, with `->` and a line for each arm",
    }
    LetCondition = "R0044", "an `if let` that doesn't give one value one name" {
        LetPattern: "after `if let` comes a name, `=` and a value: use `when` to look at cases",
        LetJoined: "`if let` can't be joined with `&&` or `||`: put another `if` inside it",
    }
    // Contracts.
    MisplacedClause = "R0050", "a `requires` or `ensures` that isn't between a function's signature and its body" {
        MisplacedClause: "`requires` and `ensures` go between a function's signature and its body",
    }
    SignatureOrder = "R0051", "the return type, `requires` and `ensures` are in another order" {
        RequiresAfterEnsures: "`requires` goes before `ensures`",
        ReturnTypeAfterClause: "the return type goes before `requires` and `ensures`",
    }
    NoClause = "R0052", "something in a contract that belongs to no clause" {
        ConditionWithoutClause: "each condition needs its own `requires` or `ensures`",
        ExpectedClause: "expected `requires`, `ensures` or the function's body",
    }
    // What the design has and the compiler doesn't yet.
    NotBuilt = "R0060", "a part of rok that isn't built yet" {
        NotBuilt: "not built yet: this is for a later version of rok",
    }
}

#[cfg(test)]
mod tests {
    use super::Code;

    #[test]
    fn a_code_is_used_once_and_they_are_in_order() {
        let codes: Vec<_> = Code::ALL.iter().map(|c| c.as_str()).collect();
        assert!(codes.is_sorted_by(|a, b| a < b), "{codes:?}");
        assert!(codes.iter().all(|c| c.len() == 5 && ("R0001"..="R0099").contains(c)), "{codes:?}");
        assert!(Code::ALL.iter().all(|c| !c.title().is_empty()));
    }

    /// A message names its error, so that one without its code can still be looked up.
    #[test]
    fn a_message_has_one_code() {
        let mut messages: Vec<_> = Code::ALL.iter().flat_map(|c| c.messages()).collect();
        let all = messages.len();
        messages.sort();
        messages.dedup();
        assert_eq!(messages.len(), all);
        assert!(messages.iter().all(|m| !m.is_empty()));
    }
}
