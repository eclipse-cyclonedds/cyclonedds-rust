//! The [`Sertype`] represents the extension point to thread through
//! language-binding specific behavior through Cyclone.
//!
//! The name of the corresponding type, whether the associated topic is keyed,
//! and the set of interface functions are registered with Cyclone through the
//! [`cyclonedds_sys::ddsi_sertype`].

use std::cell::UnsafeCell;
use std::sync::Arc;

use crate::internal::ffi;
use crate::internal::type_support::TypeSupport;
use crate::xtypes::Version;

/// The extension point for wrapping [`cyclonedds_sys::ddsi_sertype`].
#[repr(C)]
#[derive(Debug)]
pub struct Sertype<T>
where
    T: crate::Topicable,
{
    /// The part that is shared with Cyclone DDS.
    ///
    /// Other threads can change the reference count at any time, even while
    /// there is a shared reference to the [`Sertype`]. So this requires an
    /// [`UnsafeCell`], and there must not be any reference to its contents
    /// unless the [`Sertype`] is not shared.
    pub(crate) inner: UnsafeCell<cyclonedds_sys::ddsi_sertype>,
    /// The description of the type or null, see
    /// [`type_support`](Self::type_support).
    ///
    /// This is created by [`Arc::into_raw`]. It is owned by the sertype unless
    /// [`base_sertype`](cyclonedds_sys::ddsi_sertype::base_sertype) is set, in
    /// which case it is borrowed from the base. The operations that access and
    /// release it are unsafe, so they are implemented in
    /// [`sertype_ops`](ffi::sertype_ops).
    pub(crate) type_support: *const TypeSupport,
    /// The encoding that is used for writing.
    pub(crate) version: Version,
    /// Whether samples are discarded if they do not contain all of the members.
    pub(crate) prevent_type_widening: bool,
    phantom: std::marker::PhantomData<T>,
}

impl<T> Sertype<T>
where
    T: crate::Topicable,
{
    // NOTE: the struct update syntax has been used intentionally even though all
    // the fields are specified. This is to ensure that this code will still compile
    // even if the C library adds new ops in the future.
    #[allow(clippy::needless_update)]
    pub(crate) const SERTYPE_OPS: cyclonedds_sys::ddsi_sertype_ops =
        cyclonedds_sys::ddsi_sertype_ops {
            version: ffi::sertype_ops::SertypeVersion::V0.as_ffi(),
            arg: ffi::sertype_ops::ARG,
            free: Some(ffi::sertype_ops::free::<T>),
            zero_samples: Some(ffi::sertype_ops::zero_samples::<T>),
            realloc_samples: Some(ffi::sertype_ops::realloc_samples::<T>),
            free_samples: Some(ffi::sertype_ops::free_samples::<T>),
            equal: Some(ffi::sertype_ops::equal::<T>),
            hash: Some(ffi::sertype_ops::hash::<T>),
            type_id: Some(ffi::sertype_ops::type_id::<T>),
            type_map: Some(ffi::sertype_ops::type_map::<T>),
            type_info: Some(ffi::sertype_ops::type_info::<T>),
            derive_sertype: Some(ffi::sertype_ops::derive_sertype::<T>),
            // These are optional and only used for PSMX plugins, which are not
            // supported.
            get_serialized_size: None,
            serialize_into: None,
            ..ffi::sertype_ops::zeroed_sertype_ops()
        };
    // NOTE: the struct update syntax has been used intentionally even though all
    // the fields are specified. This is to ensure that this code will still compile
    // even if the C library adds new ops in the future.
    #[allow(clippy::needless_update)]
    pub(crate) const SERDATA_OPS: cyclonedds_sys::ddsi_serdata_ops =
        cyclonedds_sys::ddsi_serdata_ops {
            eqkey: Some(ffi::serdata_ops::eqkey::<T>),
            get_size: Some(ffi::serdata_ops::get_size::<T>),
            from_ser: Some(ffi::serdata_ops::from_ser::<T>),
            from_ser_iov: Some(ffi::serdata_ops::from_ser_iov::<T>),
            from_keyhash: Some(ffi::serdata_ops::from_keyhash::<T>),
            from_sample: Some(ffi::serdata_ops::from_sample::<T>),
            to_ser: Some(ffi::serdata_ops::to_ser::<T>),
            to_ser_ref: Some(ffi::serdata_ops::to_ser_ref::<T>),
            to_ser_unref: Some(ffi::serdata_ops::to_ser_unref::<T>),
            to_sample: Some(ffi::serdata_ops::to_sample::<T>),
            to_untyped: Some(ffi::serdata_ops::to_untyped::<T>),
            untyped_to_sample: Some(ffi::serdata_ops::untyped_to_sample::<T>),
            free: Some(ffi::serdata_ops::free::<T>),
            print: Some(ffi::serdata_ops::print::<T>),
            get_keyhash: Some(ffi::serdata_ops::get_keyhash::<T>),
            // Cyclone DDS does not use PSMX plugins for writers and readers without
            // these operations, so that samples are delivered in the usual way.
            from_loaned_sample: None,
            from_psmx: None,
            ..ffi::serdata_ops::zeroed_serdata_ops()
        };

    /// Create a new [`Sertype<T>`]. Types without a description do not have any
    /// `type_support`.
    pub fn new(
        type_name: &std::ffi::CStr,
        topic_has_key: bool,
        type_support: Option<TypeSupport>,
    ) -> Self {
        let (version, data_representations) = type_support.as_ref().map_or(
            (
                Version::Xcdr1,
                cyclonedds_sys::DDS_DATA_REPRESENTATION_FLAG_XCDR1,
            ),
            |type_support| {
                (
                    type_support.default_version(),
                    type_support.data_representations(),
                )
            },
        );
        let mut data_type_props = 0;
        if version == Version::Xcdr2 {
            data_type_props |= cyclonedds_sys::dds_data_type_properties_t::from(
                cyclonedds_sys::DDS_DATA_TYPE_DEFAULTS_TO_XCDR2,
            );
        }
        if topic_has_key {
            data_type_props |= cyclonedds_sys::dds_data_type_properties_t::from(
                cyclonedds_sys::DDS_DATA_TYPE_CONTAINS_KEY,
            );
        }

        let inner = ffi::ddsi_sertype_new(
            type_name,
            &Self::SERTYPE_OPS,
            &Self::SERDATA_OPS,
            data_type_props,
            data_representations,
        );

        Sertype {
            inner: inner.into(),
            type_support: type_support.map_or(std::ptr::null(), |type_support| {
                Arc::into_raw(Arc::new(type_support))
            }),
            version,
            prevent_type_widening: false,
            phantom: std::marker::PhantomData,
        }
    }
}

impl<T> Drop for Sertype<T>
where
    T: crate::Topicable,
{
    fn drop(&mut self) {
        debug_assert!(
            self.inner.get_mut().base_sertype.is_null(),
            "Cyclone DDS releases derived sertypes without dropping them"
        );
        ffi::ddsi_sertype_fini(self.inner.get_mut());
        self.release_type_support();
    }
}
