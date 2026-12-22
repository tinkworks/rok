//! What can be wrong with a project: one table of codes.

macro_rules! codes {
    ($($name:ident = $code:literal, $title:literal;)*) => {
        /// Every error about `rok.toml` and a project's folders, `R1101` to `R1199`. A code keeps its meaning for ever: a new
        /// error gets a new one, and one that goes away leaves its number unused.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Code {
            $($name,)*
        }

        impl Code {
            pub const ALL: &[Code] = &[$(Code::$name,)*];

            /// As it is shown and searched for: `R1101`.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Code::$name => $code,)*
                }
            }

            /// What is wrong, in general.
            pub fn title(self) -> &'static str {
                match self {
                    $(Code::$name => $title,)*
                }
            }
        }
    };
}

codes! {
    // rok.toml.
    Unreadable = "R1101", "`rok.toml` isn't written as rok reads it";
    UnknownKey = "R1102", "`rok.toml` has no such key";
    Twice = "R1103", "a key or an entry is given twice";
    BadValue = "R1104", "a value that its key can't have";
    NoSuchFolder = "R1105", "`optimize` names no folder with code";
    // Folders and files.
    FolderName = "R1106", "a folder's name can't be written in a `use`";
    LetterCase = "R1107", "names differ only in upper and lower case";
    ProgramTwice = "R1108", "two programs have one name";
    FolderInBin = "R1109", "a folder with code in `src/bin`";
    NoSource = "R1110", "a project has no folder `src`";
}

#[cfg(test)]
mod tests {
    use super::Code;

    #[test]
    fn a_code_is_used_once_and_they_are_in_order() {
        let codes: Vec<_> = Code::ALL.iter().map(|c| c.as_str()).collect();
        assert!(codes.is_sorted_by(|a, b| a < b), "{codes:?}");
        assert!(codes.iter().all(|c| c.len() == 5 && c.starts_with("R11")), "{codes:?}");
    }
}
