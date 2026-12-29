//! Errors that occur while encoding and decoding samples and keys.

/// The reason why a sample could not be encoded or decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// The data ended before the value was complete.
    UnexpectedEnd,
    /// The data is malformed.
    Malformed(&'static str),
    /// The implementation of [`serde`] for a type does not match its
    /// [description](crate::xtypes::XType).
    Mismatch(&'static str),
    /// A sequence or a string exceeds its bound, or the length of a value does
    /// not fit in 32 bits.
    TooLong,
    /// A string contains a null character, which is not possible in IDL.
    NullCharacter,
    /// An error that was reported by the implementation of [`serde`] for a
    /// type.
    Custom(String),
    /// An error that occurred in a member of a struct or a union.
    Member {
        /// The names of the nested members separated by dots.
        path: String,
        /// The reason for the error.
        source: Box<Self>,
    },
}

impl CodecError {
    /// Adds the name of the member in which the error occurred.
    #[must_use]
    pub(crate) fn in_member(self, name: &str) -> Self {
        let (path, source) = match self {
            Self::Member { path, source } => (format!("{name}.{path}"), source),
            source => (name.to_owned(), Box::new(source)),
        };
        Self::Member { path, source }
    }

    /// Whether the type does not match its description, regardless of the member
    /// in which this was noticed.
    pub(crate) fn is_mismatch(&self) -> bool {
        match self {
            Self::Mismatch(_) => true,
            Self::Member { source, .. } => source.is_mismatch(),
            Self::UnexpectedEnd
            | Self::Malformed(_)
            | Self::TooLong
            | Self::NullCharacter
            | Self::Custom(_) => false,
        }
    }
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnexpectedEnd => write!(f, "unexpected end of data"),
            Self::Malformed(reason) => write!(f, "malformed data: {reason}"),
            Self::Mismatch(reason) => {
                write!(f, "the type does not match its description: {reason}")
            }
            Self::TooLong => write!(f, "the length exceeds the limit"),
            Self::NullCharacter => write!(f, "strings can't contain null characters"),
            Self::Custom(message) => write!(f, "{message}"),
            Self::Member { path, source } => write!(f, "member `{path}`: {source}"),
        }
    }
}

impl std::error::Error for CodecError {}

impl serde::ser::Error for CodecError {
    fn custom<T>(message: T) -> Self
    where
        T: std::fmt::Display,
    {
        Self::Custom(message.to_string())
    }
}

impl serde::de::Error for CodecError {
    fn custom<T>(message: T) -> Self
    where
        T: std::fmt::Display,
    {
        Self::Custom(message.to_string())
    }
}
