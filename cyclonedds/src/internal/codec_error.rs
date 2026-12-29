//! Errors that occur while encoding and decoding keys.

/// The reason why a key could not be encoded or decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// The data ended before the value was complete.
    UnexpectedEnd,
    /// The data is malformed.
    Malformed(&'static str),
    /// The implementation of [`serde`] for a type requires a feature that is not
    /// supported.
    Mismatch(&'static str),
    /// The length of a value does not fit in 32 bits.
    TooLong,
    /// An error that was reported by the implementation of [`serde`] for a
    /// type.
    Custom(String),
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnexpectedEnd => write!(f, "unexpected end of data"),
            Self::Malformed(reason) => write!(f, "malformed data: {reason}"),
            Self::Mismatch(reason) => write!(f, "unsupported type: {reason}"),
            Self::TooLong => write!(f, "the length exceeds the limit"),
            Self::Custom(message) => write!(f, "{message}"),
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
