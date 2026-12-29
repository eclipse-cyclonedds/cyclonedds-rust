//! Errors in the description of types.

/// The reason why a type could not be described.
///
/// The [`Display`](std::fmt::Display) implementation contains the names of the
/// types and the members that lead to the problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DescribeError {
    kind: crate::Error,
    /// The names of the types and members that contain the problem, starting
    /// with the innermost one.
    context: Vec<String>,
    reason: String,
}

impl DescribeError {
    /// The description is invalid, which corresponds to
    /// [`Error::BadParameter`](crate::Error::BadParameter).
    #[must_use]
    pub fn invalid(reason: impl Into<String>) -> Self {
        Self::new(crate::Error::BadParameter, reason.into())
    }

    /// The type can't be represented, which corresponds to
    /// [`Error::Unsupported`](crate::Error::Unsupported).
    #[must_use]
    pub fn unsupported(reason: impl Into<String>) -> Self {
        Self::new(crate::Error::Unsupported, reason.into())
    }

    const fn new(kind: crate::Error, reason: String) -> Self {
        Self {
            kind,
            context: Vec::new(),
            reason,
        }
    }

    /// Adds the name of the type that contains the problem.
    #[must_use]
    pub(crate) fn in_type(self, type_name: &str) -> Self {
        self.within(type_name.to_owned())
    }

    /// Adds the name of the member that contains the problem.
    #[doc(hidden)]
    #[must_use]
    pub fn in_member(self, type_name: &str, member: &str) -> Self {
        self.within(format!("{type_name}.{member}"))
    }

    fn within(mut self, context: String) -> Self {
        // Do not repeat the same member for every level of a recursive type.
        if self.context.last() != Some(&context) {
            self.context.push(context);
        }
        self
    }

    /// Logs the details, which are not part of [`Error`](crate::Error).
    pub(crate) fn log(self) -> crate::Error {
        crate::internal::ffi::log_error(&format!("unable to describe {self}"));
        self.into()
    }
}

impl std::fmt::Display for DescribeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for context in self.context.iter().rev() {
            write!(f, "`{context}`: ")?;
        }
        write!(f, "{}", self.reason)
    }
}

impl std::error::Error for DescribeError {}

impl From<DescribeError> for crate::Error {
    fn from(error: DescribeError) -> Self {
        error.kind
    }
}
