//! The encodings of samples and keys.
//!
//! How a sample is encoded depends on whether its topic type has a
//! [description](crate::Topicable::type_description):
//!
//! - Without a description, samples are encoded in plain XCDR1 by the [`cdr_encoding`] crate, which
//!   only knows what [`serde`] provides. It does not support XCDR2, which key hashes are based on,
//!   so [`plain_cdr2`] implements this for keys.
//! - With a description, the [`encoder`] and the [`decoder`] follow the description. This is needed
//!   for everything that `serde` does not know, such as the ids of members, the extensibility of
//!   types and the values of enum literals. They support both XCDR1 and XCDR2, and [`layout`]
//!   determines which parts of a type belong to the key.

pub(crate) mod decoder;
mod default;
pub(crate) mod encoder;
pub(crate) mod layout;
pub(crate) mod plain_cdr2;
