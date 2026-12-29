/// A type that can be used as a DDS topic payload.
///
/// Implement this trait to register a type as a DDS topic payload. The derive
/// macro [`Topicable`](cyclonedds_macros::Topicable) handles the common case;
/// implement manually when you need control over the key type or type name.
///
/// # Keys
///
/// Every [`Topicable`] type has an associated [`Key`](Topicable::Key) type that
/// uniquely identifies an instance. For unkeyed topics, use any zero-sized type
/// as the key ([`()`](primitive@unit) being the straightforward choice), and
/// all samples will be treated as belonging to a single instance.
///
/// If using the [`derive`](cyclonedds_macros::Topicable) macro, a hidden type
/// gets generated which contains just the fields marked as a key fields. To
/// access this type see the [`Key` type alias](crate::topicable::Key).
///
/// # Examples
///
/// ```
/// #[derive(
///     cyclonedds::Topicable, serde::Serialize, serde::Deserialize, Default, Clone, Debug,
/// )]
/// struct Temperature {
///     #[dds(key)]
///     sensor_id: u32,
///     value: f32,
/// }
/// ```
///
/// Manual implementation:
///
/// ```
/// #[derive(serde::Serialize, serde::Deserialize, Clone, Default, Debug)]
/// struct Temperature {
///     sensor_id: u32,
///     value: f32,
/// }
///
/// impl cyclonedds::Topicable for Temperature {
///     type Key = u32;
///
///     fn from_key(key: &u32) -> Self {
///         Self {
///             sensor_id: *key,
///             value: 0.0,
///         }
///     }
///
///     fn as_key(&self) -> u32 {
///         self.sensor_id
///     }
/// }
/// ```
pub trait Topicable:
    serde::ser::Serialize
    + serde::de::DeserializeOwned
    + std::default::Default
    + std::clone::Clone
    + std::fmt::Debug
{
    /// The key type that uniquely identifies an instance of this topic.
    ///
    /// For unkeyed topics, use any zero-sized type as the key
    /// ([`()`](primitive@unit) being the straightforward choice), and all
    /// samples will be treated as belonging to a single instance.
    ///
    /// The key type must implement [`CdrBounds`](crate::cdr_bounds::CdrBounds)
    /// to provide serialization size information required by DDS when
    /// computing keyhashes. It is not used for types with a
    /// [description](Self::type_description), which already contains this
    /// information. Manual implementations of such types can return
    /// [`CdrSize::Unbounded`](crate::cdr_bounds::CdrSize::Unbounded).
    type Key: serde::ser::Serialize
        + serde::de::DeserializeOwned
        + std::default::Default
        + std::clone::Clone
        + std::fmt::Debug
        + std::cmp::PartialEq
        + std::hash::Hash
        + crate::cdr_bounds::CdrBounds;

    /// Whether this type has a meaningful key.
    ///
    /// `false` when `Self::Key` is `()`, in which case all samples belong to a
    /// single instance. By default it is derived from the size of `Self::Key` at
    /// compile time.
    ///
    /// Types with a [description](Self::type_description) are keyed if the
    /// description contains a key, even if the size of `Self::Key` is zero, e.g.
    /// for an enum with a single variant. The derive macro sets this for them,
    /// and manual implementations have to override it in this case. Any other
    /// value than the default produces unintuitive behavior otherwise.
    #[doc(hidden)]
    const IS_KEYED: bool = std::mem::size_of::<Self::Key>() != 0;

    /// Forces MD5 keyhash generation regardless of key size.
    ///
    /// By default, the big-endian CDR serialization of the key is used as the
    /// keyhash when the maximum serialized key size is 16 bytes or fewer, and
    /// MD5 otherwise. Set this to `true` to force MD5 unconditionally.
    const FORCE_MD5_KEYHASH: bool = false;

    /// Constructs a default instance of `Self` from a key.
    ///
    /// Used to materialize a full sample from a key-only notification. Fields
    /// not part of the key should be set to their default values.
    fn from_key(key: &Self::Key) -> Self;

    /// Extracts the key from this instance.
    ///
    /// If the type has a [description](Self::type_description) then an instance
    /// is identified by the serialized form of the members that belong to the
    /// key. Any other data in the key is ignored. Otherwise two keys refer to
    /// the same instance if they are [equal](PartialEq).
    fn as_key(&self) -> Self::Key;

    /// Returns the DDS type name for this type.
    ///
    /// Defaults to the Rust type name as it would appear within the crate.
    /// Override when interoperating with an existing system whose IDL type
    /// names differ from the Rust type names.
    #[must_use]
    fn dds_type_name() -> impl AsRef<str> {
        crate::xtypes::default_type_name::<Self>()
    }

    /// Describes this type for the DDS type system.
    ///
    /// The derive macro implements this if the `extensibility` attribute is
    /// used, e.g. `#[dds(extensibility = "final")]`. Types with a
    /// description support the XCDR2 data representation and their type
    /// information is published during discovery. Most of them also support
    /// XCDR1, see the [`xtypes`](crate::xtypes#data-representation) module.
    ///
    /// By default there is no description. Such types are limited to the XCDR1
    /// data representation, and only the names of the types are compared to
    /// determine whether readers and writers are compatible.
    ///
    /// When implementing this manually, the key members in the description and
    /// their order have to correspond to [`Key`](Topicable::Key), which has to
    /// be a struct with named fields or a tuple. Creating a topic fails if the
    /// default value of the key does not match the description. This does not
    /// detect all of the mistakes, e.g. the type of the elements of an empty
    /// collection is not checked. In this case writing a sample returns an error.
    ///
    /// # Errors
    ///
    /// Returns an error if the description is invalid. In this case it is not
    /// possible to create a topic, and the details are written to the log of
    /// Cyclone DDS.
    fn type_description() -> Result<Option<crate::xtypes::Type>, crate::xtypes::DescribeError> {
        Ok(None)
    }
}

/// Evaluates to the [`Key`](Topicable::Key) type associated with the
/// [`Topicable`] type `T`.
///
/// # Examples
/// ```
/// use cyclonedds::{Key, Topicable};
///
/// #[derive(Topicable, serde::Serialize, serde::Deserialize, Default, Clone, Debug)]
/// struct Data {
///     #[dds(key)]
///     pub x: i32,
///     #[dds(key)]
///     pub y: i32,
///     pub message: String,
/// }
///
/// let data = Data {
///     x: 1,
///     y: 2,
///     ..Data::default()
/// };
///
/// // Access the `Key` of `Data` via the type alias.
/// let key = Key::<Data> { x: 1, y: 2 };
///
/// // The keys are equal.
/// assert_eq!(key, data.as_key());
/// ```
pub type Key<T> = <T as Topicable>::Key;
