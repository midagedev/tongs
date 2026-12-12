//! Names with a rule (R8): a head's name, a tool error's name, an environment variable's name, a work folder's path.
//! Each constructor checks its rule once; after that nothing checks it again, and a journal line that breaks it does
//! not read.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A name that breaks its type's rule.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    /// The text is not a name of this kind.
    #[error("bad_name: `{text}` is not a {what}: {rule} — pick a name that follows the rule")]
    Bad {
        /// What the text was read as: `head name`, `error name`, `variable name`, `folder path`.
        what: &'static str,
        /// The rule, in words.
        rule: &'static str,
        /// The text as given.
        text: String,
    },
}

/// Defines a `String` newtype whose constructor checks `$valid`.
macro_rules! name_type {
    ($(#[$doc:meta])* $name:ident, $what:literal, $rule:literal, $valid:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            #[doc = concat!("The ", $what, " `text`, if it follows the rule: ", $rule, ".")]
            ///
            /// # Errors
            ///
            /// [`NameError::Bad`] when it does not.
            pub fn new(text: impl Into<String>) -> Result<Self, NameError> {
                let text = text.into();
                let valid: fn(&str) -> bool = $valid;
                if valid(&text) {
                    Ok(Self(text))
                } else {
                    Err(NameError::Bad {
                        what: $what,
                        rule: $rule,
                        text,
                    })
                }
            }

            /// The name.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
            }
        }
    };
}

name_type!(
    /// A head's name (design §3.3): `main` is the session's first.
    HeadName,
    "head name",
    "1 to 64 ASCII letters, digits, `.`, `_` or `-`, starting with a letter or digit",
    |text| {
        text.len() <= 64
            && text.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    }
);

impl HeadName {
    /// `main`, the head a session starts with.
    #[must_use]
    pub fn main() -> Self {
        Self(String::from("main"))
    }
}

name_type!(
    /// A tool error's name, as the model and the host read it (`unknown_tool`, `bad_arguments`, …).
    ErrorName,
    "error name",
    "1 to 64 lowercase ASCII letters, digits or `_`, starting with a letter",
    |text| {
        text.len() <= 64
            && text.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    }
);

name_type!(
    /// An environment variable's name, as `shell`'s allow-list holds it (design §7.5).
    EnvName,
    "variable name",
    "1 to 255 bytes with no `=` and no NUL",
    |text| !text.is_empty() && text.len() <= 255 && !text.contains(['=', '\0'])
);

name_type!(
    /// A work folder as a journal records it (design §3.1): the absolute path a session's tools were rooted at when it
    /// was made, as [`crate::workfolder::WorkFolder`] holds it (symlinks followed). The text is kept as recorded and
    /// compared as text: the folder it names may no longer exist. [`FolderPath::new`] is the one way to make one, for
    /// a journal read and for a work folder granted alike, so a folder that is written reads back.
    FolderPath,
    "folder path",
    "an absolute path: it starts with `/` or `\\`, or with a drive letter, `:` and a separator, and holds no NUL",
    absolute
);

name_type!(
    /// The inbox file a session reads messages from, as a journal records it (design §7.8): the absolute path the host
    /// named when it attached the inbox, so a program that sends to the session from another folder finds the same file.
    InboxPath,
    "inbox path",
    "an absolute path: it starts with `/` or `\\`, or with a drive letter, `:` and a separator, and holds no NUL",
    absolute
);

/// The rule of a recorded path: absolute in the grammar of either system, and no NUL.
fn absolute(text: &str) -> bool {
    let drive = matches!(
        text.as_bytes(),
        [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic()
    );
    (text.starts_with(['/', '\\']) || drive) && !text.contains('\0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_their_rules() {
        assert!(HeadName::new("main").is_ok(), "main is a head name");
        assert!(
            HeadName::new("try-2.b_c").is_ok(),
            "dots, dashes and underscores are allowed inside"
        );
        assert!(
            HeadName::new("-x").is_err(),
            "a head name starts with a letter or digit"
        );
        assert!(HeadName::new("").is_err(), "a head name is not empty");
        assert!(HeadName::new("a b").is_err(), "a head name has no space");
        assert!(
            HeadName::new("x".repeat(65)).is_err(),
            "a head name is at most 64 bytes"
        );
        assert!(
            ErrorName::new("unknown_tool").is_ok(),
            "snake case is an error name"
        );
        assert!(
            ErrorName::new("Unknown").is_err(),
            "an error name is lowercase"
        );
        assert!(EnvName::new("PATH").is_ok(), "PATH is a variable name");
        assert!(EnvName::new("A=B").is_err(), "a variable name has no `=`");
    }

    #[test]
    fn a_folder_path_is_absolute_and_never_empty() {
        for good in [
            "/work/a",
            "/",
            "C:\\work\\a",
            "c:/work",
            "\\\\server\\share\\a",
        ] {
            assert!(
                FolderPath::new(good).is_ok(),
                "`{good}` is an absolute path of one grammar or the other"
            );
        }
        for bad in ["", "work/a", "./a", "~/a", "C:", "C:a", "1:/x", "/a\0b"] {
            assert!(
                FolderPath::new(bad).is_err(),
                "`{}` is not an absolute path: an empty, relative, drive-relative or NUL-holding text is refused",
                bad.escape_debug()
            );
        }
    }
}
