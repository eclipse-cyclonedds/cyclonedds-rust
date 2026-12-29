//! Operations that allow Cyclone to interact with Rust allocated data
//! structures. These are threaded through the [`Serdata`] type.

use std::io::Write;

use crate::cdr_bounds::{CdrBounds, CdrSize};
use crate::internal::cdr::plain_cdr2;
use crate::internal::codec_error::CodecError;
use crate::internal::ffi::InternalSample;
use crate::internal::key_hash::KeyHash;
use crate::internal::serdata::{Kind, Serdata, SerializationError};
use crate::internal::sertype::Sertype;
use crate::internal::type_support::deserialize_boxed;
use crate::sample::SampleOrKeyInner as SampleOrKey;

/// The size of the RTPS header in bytes.
pub const DDSI_RTPS_HEADER_SIZE: usize = 4;

/// This exists to ensure that initializing `cyclonedds_sys::ddsi_serdata_ops`
/// will work in const contexts even if more fields are added down the line to
/// Cyclone DDS.
pub(crate) const fn zeroed_serdata_ops() -> cyclonedds_sys::ddsi_serdata_ops {
    // SAFETY: `cyclonedds_sys::ddsi_serdata_ops` is repr(C) and consists solely of
    // function pointers and various integer types.
    unsafe { std::mem::MaybeUninit::zeroed().assume_init() }
}

/// Compares the keys of two [`Serdata`] instances for equality.
///
/// ## Safety
/// The `lhs` and `rhs` must be non-null pointers to fully-initialized
/// [`Serdata`].
pub unsafe extern "C" fn eqkey<T>(
    lhs: *const cyclonedds_sys::ddsi_serdata,
    rhs: *const cyclonedds_sys::ddsi_serdata,
) -> bool
where
    T: crate::Topicable,
{
    let lhs = unsafe { &*lhs.cast::<Serdata<T>>() };
    let rhs = unsafe { &*rhs.cast::<Serdata<T>>() };

    lhs.has_same_key(rhs)
}

/// Returns the serialized size (in bytes) of the sample contained in the given
/// `Serdata` + the size of the DDSI RTPS header.
///
/// ## Safety
/// The `serdata`  must be a non-null pointer to a fully-initialized
/// [`Serdata`].
pub unsafe extern "C" fn get_size<T>(serdata: *const cyclonedds_sys::ddsi_serdata) -> u32
where
    T: crate::Topicable,
{
    let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };

    u32::try_from(
        serdata
            .serialized()
            .expect("unable to serialize data")
            .len(),
    )
    .expect("serialized data out of bounds")
}

/// Moves a [`Serdata`] to the heap or returns a null pointer if it could not be
/// created.
fn into_raw<T>(serdata: Result<Serdata<T>, SerializationError>) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    serdata.map_or(std::ptr::null_mut(), |serdata| {
        Box::into_raw(Box::new(serdata)).cast()
    })
}

/// Serializes the data in advance, so that errors are noticed while the
/// [`Serdata`] is created.
///
/// Cyclone DDS requests the size of every [`Serdata`], including those that were
/// received, and [`get_size`] can't report an error.
fn ensure_serializable<T>(serdata: Serdata<T>) -> Result<Serdata<T>, SerializationError>
where
    T: crate::Topicable,
{
    let length = serdata.serialized()?.len();
    u32::try_from(length)
        .map(|_length| serdata)
        .map_err(|_error| CodecError::TooLong.into())
}

fn deserialize_cdr<'de, T, BO>(bytes: &'de [u8]) -> Result<Box<T>, cdr_encoding::Error>
where
    T: serde::Deserialize<'de> + Default,
    BO: byteorder::ByteOrder,
{
    let mut decoder = cdr_encoding::CdrDeserializer::<BO>::new(bytes);
    deserialize_boxed(&mut decoder)
}

/// Creates a [`Serdata`] from a serialized sample or key.
///
/// Returns a null pointer if the data is invalid and logs the reason, because
/// Cyclone only reports that the deserialization failed.
pub(crate) fn from_ser_buffer<T>(
    sertype: &Sertype<T>,
    kind: Kind,
    buffer: &[u8],
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let serdata = deserialize(sertype, kind, buffer).and_then(ensure_serializable);
    let serdata = serdata.inspect_err(|error| {
        crate::internal::ffi::log_warning(&format!(
            "unable to deserialize `{}`: {error}",
            T::dds_type_name().as_ref()
        ));
    });
    into_raw(serdata)
}

fn deserialize<T>(
    sertype: &Sertype<T>,
    kind: Kind,
    buffer: &[u8],
) -> Result<Serdata<T>, SerializationError>
where
    T: crate::Topicable,
{
    fn deserialize_plain<T: crate::Topicable, BO: byteorder::ByteOrder>(
        kind: Kind,
        bytes: &[u8],
    ) -> Result<SampleOrKey<T>, cdr_encoding::Error> {
        match kind {
            Kind::Key => deserialize_cdr::<T::Key, BO>(bytes).map(SampleOrKey::from_boxed_key),
            Kind::Data => deserialize_cdr::<T, BO>(bytes).map(SampleOrKey::from_boxed_sample),
        }
    }

    if let Some(type_support) = sertype.type_support() {
        let (sample, version) = match kind {
            Kind::Key => type_support
                .deserialize_key(buffer)
                .map(|(key, version)| (SampleOrKey::from_boxed_key(key), version)),
            Kind::Data => type_support
                .deserialize_sample(buffer, sertype.prevent_type_widening)
                .map(|(sample, version)| (SampleOrKey::from_boxed_sample(sample), version)),
        }?;
        return Serdata::with_version(sertype, sample, version);
    }

    let (header, bytes) = buffer
        .split_at_checked(DDSI_RTPS_HEADER_SIZE)
        .ok_or(CodecError::UnexpectedEnd)?;
    let sample = match header {
        [0x0, 0x0, ..] => deserialize_plain::<T, byteorder::BigEndian>(kind, bytes),
        [0x0, 0x1, ..] => deserialize_plain::<T, byteorder::LittleEndian>(kind, bytes),
        _ => return Err(CodecError::Malformed("unknown encapsulation").into()),
    }?;
    Serdata::new(sertype, sample)
}

fn copy_from_fragment(fragment_chain: &cyclonedds_sys::ddsi_rdata, size: usize) -> Option<Vec<u8>> {
    if fragment_chain.min != 0 {
        return None;
    }

    let mut buffer = vec![0; size];
    let mut offset = 0;

    let mut fragment = fragment_chain;
    loop {
        let min = fragment.min as usize;
        let maxp1 = fragment.maxp1 as usize;

        if offset < min {
            return None;
        }

        if maxp1 > offset {
            let number_of_bytes = maxp1 - offset;

            let buffer = buffer.get_mut(offset..offset + number_of_bytes)?;

            let src = unsafe {
                std::slice::from_raw_parts(
                    (fragment.rmsg as *const u8)
                        .add(std::mem::size_of::<cyclonedds_sys::ddsi_rmsg>())
                        .add(fragment.payload_zoff as usize)
                        .add(offset - min),
                    number_of_bytes,
                )
            };

            buffer.copy_from_slice(src);

            offset = maxp1;
        }

        if fragment.nextfrag.is_null() {
            break;
        }

        fragment = unsafe { &*fragment.nextfrag }
    }

    if offset == size { Some(buffer) } else { None }
}

///
/// ## Safety
pub unsafe extern "C" fn from_ser<T>(
    sertype: *const cyclonedds_sys::ddsi_sertype,
    kind: cyclonedds_sys::ddsi_serdata_kind,
    fragment_chain: *const cyclonedds_sys::ddsi_rdata,
    size: usize,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let sertype = unsafe { &*sertype.cast::<Sertype<T>>() };

    if fragment_chain.is_null() {
        return std::ptr::null_mut();
    }

    crate::internal::serdata::Kind::try_from(kind).map_or(std::ptr::null_mut(), |kind| {
        let fragment_chain = unsafe { &*fragment_chain };
        copy_from_fragment(fragment_chain, size).map_or(std::ptr::null_mut(), |buffer| {
            from_ser_buffer(sertype, kind, &buffer)
        })
    })
}

/// Construct a [`Serdata`] from a serialized `ddsrt_iovec_t` and return it as a
/// raw pointer.
///
/// ## Safety
/// - `serdata` must be a non-null pointer to a fully-initialized [`Serdata`].
/// - `containers` must point to a valid contiguous array of `ddsrt_iovec_t` structures of length
///   `containers_len`. Each `iov_base` must be a valid pointer to `iov_len` bytes of readable
///   memory.
/// - `size` must be less than or equal to the total number of bytes described by the
///   `ddsrt_iovec_t` array, or else out-of-bounds memory will be accessed when copying data.
/// - `T` must match the expected deserialized type, and the deserialization must not violate any
///   invariants assumed by the type (e.g., panic during construction or interior mutability
///   issues).
pub unsafe extern "C" fn from_ser_iov<T>(
    sertype: *const cyclonedds_sys::ddsi_sertype,
    kind: cyclonedds_sys::ddsi_serdata_kind,
    containers_len: cyclonedds_sys::ddsrt_msg_iovlen_t,
    containers: *const cyclonedds_sys::ddsrt_iovec_t,
    size: usize,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let sertype = unsafe { &*sertype.cast::<Sertype<T>>() };

    crate::internal::serdata::Kind::try_from(kind).map_or(std::ptr::null_mut(), |kind| {
        let mut buffer: Vec<u8> = Vec::with_capacity(size);

        // `ddsrt_msg_iovlen_t` is already a `usize` under Linux
        #[cfg(not(target_os = "linux"))]
        let Ok(containers_len) = usize::try_from(containers_len) else {
            return std::ptr::null_mut();
        };

        let containers = unsafe { std::slice::from_raw_parts(containers, containers_len) };

        let mut offset = 0;
        for container in containers {
            let container_iov_len = container.iov_len;

            // `ddsrt_iov_len_t` is a `usize` for every platform except Windows.
            #[cfg(target_os = "windows")]
            let Ok(container_iov_len) = usize::try_from(container_iov_len) else {
                return std::ptr::null_mut();
            };

            let len = if container_iov_len + offset > size {
                size - offset
            } else {
                container_iov_len
            };

            let container =
                unsafe { std::slice::from_raw_parts(container.iov_base as *const u8, len) };
            buffer.extend_from_slice(container);
            offset += len;
        }
        from_ser_buffer(sertype, kind, &buffer)
    })
}

pub(crate) fn from_keyhash_with_mode<T>(
    sertype: &Sertype<T>,
    keyhash: &cyclonedds_sys::ddsi_keyhash,
    force_md5: bool,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    if let Some(type_support) = sertype.type_support() {
        if force_md5 {
            return std::ptr::null_mut();
        }
        return type_support.key_from_key_hash(&keyhash.value).map_or(
            std::ptr::null_mut(),
            |key| {
                into_raw(
                    Serdata::new(sertype, SampleOrKey::from_boxed_key(key))
                        .and_then(ensure_serializable),
                )
            },
        );
    }

    let max_possible_serialized_size = T::Key::max_serialized_cdr_size();

    if force_md5 || max_possible_serialized_size > CdrSize::Bounded(16) {
        // The key hash is based on MD5 and so can't be reconstructed into a key.
        std::ptr::null_mut()
    } else {
        // The key hash is just the big-endian XCDR2 serialized form of the key.
        deserialize_boxed(&mut plain_cdr2::Deserializer::new(&keyhash.value)).map_or(
            std::ptr::null_mut(),
            |key: Box<T::Key>| {
                into_raw(
                    Serdata::new(sertype, SampleOrKey::from_boxed_key(key))
                        .and_then(ensure_serializable),
                )
            },
        )
    }
}

///
/// ## Safety
pub unsafe extern "C" fn from_keyhash<T>(
    sertype: *const cyclonedds_sys::ddsi_sertype,
    keyhash: *const cyclonedds_sys::ddsi_keyhash,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let force_md5 = T::FORCE_MD5_KEYHASH;
    let sertype = unsafe { &*sertype.cast::<Sertype<T>>() };
    let keyhash = unsafe { &*keyhash };

    from_keyhash_with_mode::<T>(sertype, keyhash, force_md5)
}

/// Constructs a [`Serdata`] from a sample pointer, given a serialization kind.
///
/// Returns a null pointer if the sample can't be serialized and logs the
/// reason, because Cyclone only reports a generic error. The serialized
/// data is stored in the [`Serdata`] because the operations that Cyclone uses to
/// access it are not able to report an error.
///
/// ## Safety
/// `sertype` must be a valid, non-null pointer to a heap-allocated [`Sertype`].
pub unsafe extern "C" fn from_sample<T>(
    sertype: *const cyclonedds_sys::ddsi_sertype,
    kind: cyclonedds_sys::ddsi_serdata_kind,
    sample: *const std::ffi::c_void,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let sample = unsafe { &*(sample.cast::<InternalSample<'_, T>>()) };
    let sample = match (crate::internal::serdata::Kind::try_from(kind), sample) {
        (Ok(crate::internal::serdata::Kind::Data), InternalSample::SampleRef(sample)) => {
            SampleOrKey::new_sample((*sample).clone())
        }
        (Ok(crate::internal::serdata::Kind::Data), InternalSample::Sample(sample)) => {
            SampleOrKey::new_sample(sample.clone())
        }
        (Ok(crate::internal::serdata::Kind::Key), InternalSample::KeyRef(key)) => {
            SampleOrKey::new_key((*key).clone())
        }
        (Ok(crate::internal::serdata::Kind::Key), InternalSample::Key(key)) => {
            SampleOrKey::new_key(key.clone())
        }
        _ => return std::ptr::null_mut(),
    };

    let sertype = unsafe { &*sertype.cast::<Sertype<T>>() };
    let serdata = Serdata::new(sertype, sample).and_then(ensure_serializable);
    match serdata {
        Ok(serdata) => Box::into_raw(Box::new(serdata)).cast(),
        Err(error) => {
            crate::internal::ffi::log_error(&format!(
                "unable to serialize `{}`: {error}",
                T::dds_type_name().as_ref()
            ));
            std::ptr::null_mut()
        }
    }
}

/// Copies a part of the serialized sample to the provided buffer.
///
/// The buffer is filled with zeros if the part does not exist, because this
/// operation can't return an error.
///
/// ## Safety
/// - `serdata` must be a non-null pointer to a fully-initialized [`Serdata`].
/// - `buffer` must be valid for writes of `size` bytes.
pub unsafe extern "C" fn to_ser<T>(
    serdata: *const cyclonedds_sys::ddsi_serdata,
    offset: usize,
    size: usize,
    buffer: *mut std::ffi::c_void,
) where
    T: crate::Topicable,
{
    let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };
    let buffer = buffer.cast::<u8>();

    // The buffer may be uninitialized, so there must not be a reference to it.
    match serdata.fragment(offset, size) {
        Some(fragment) => unsafe { buffer.copy_from_nonoverlapping(fragment.as_ptr(), size) },
        None => unsafe { buffer.write_bytes(0, size) },
    }
}

/// Write the serialized bytes of a sample to the provided
/// [`cyclonedds_sys::ddsrt_iovec_t`].
///
/// This increments the `serdata` reference counter.
///
/// ## Safety
/// - `serdata`  must be a non-null pointer to a fully-initialized [`Serdata`].
/// - `container` must be a non-null pointer to an [`cyclonedds_sys::ddsrt_iovec_t`].
pub unsafe extern "C" fn to_ser_ref<T>(
    serdata: *const cyclonedds_sys::ddsi_serdata,
    offset: usize,
    size: usize,
    container: *mut cyclonedds_sys::ddsrt_iovec_t,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };
    let container = unsafe { &mut *container };

    // NOTE: on Windows, converting the fragment length to `ddsrt_iov_len_t`
    // can fail, so the closure must return an `Option` and use `and_then`.
    // On other platforms the conversion is compiled out, making this look like
    // `map` and triggering the `clippy::bind_instead_of_map` warning.
    #[allow(clippy::bind_instead_of_map)]
    serdata
        .fragment(offset, size)
        .and_then(|fragment| {
            container.iov_base = fragment.as_ptr() as *mut _;

            let iov_len = fragment.len();
            // `ddsrt_iov_len_t` is a `usize` for every platform except Windows.
            #[cfg(target_os = "windows")]
            let iov_len = cyclonedds_sys::ddsrt_iov_len_t::try_from(iov_len).ok()?;
            container.iov_len = iov_len;
            Some(())
        })
        .map_or_default(|()| unsafe { cyclonedds_sys::ddsi_serdata_ref(serdata.inner.get()) })
}

/// Relinquish the reference handed out by [`to_ser_ref`].
///
/// This decrements the `serdata` reference counter.
///
/// ## Safety
/// - `serdata`  must be a non-null pointer to a fully-initialized [`Serdata`].
#[expect(
    clippy::extra_unused_type_parameters,
    reason = "consistent with the other operations"
)]
pub unsafe extern "C" fn to_ser_unref<T>(
    serdata: *mut cyclonedds_sys::ddsi_serdata,
    _: *const cyclonedds_sys::ddsrt_iovec_t,
) where
    T: crate::Topicable,
{
    // This may free the `Serdata`, so there must not be any reference to it.
    unsafe { crate::internal::ffi::ddsi_serdata_unref(serdata) };
}

/// Copies a (deserialized) sample from a [`Serdata`] into a provided `sample`
/// pointer.
///
/// Returns `true` if a sample was present and copied, `false` otherwise.
///
/// ## Safety
/// - `sertype` must be a valid, non-null pointer to a heap-allocated [`Sertype`].
/// - `sample` must be a valid, non-null pointer that can hold a value of size `T`.
pub unsafe extern "C" fn to_sample<T>(
    serdata: *const cyclonedds_sys::ddsi_serdata,
    sample: *mut std::ffi::c_void,
    _buffer: *mut *mut std::ffi::c_void,
    _buffer_limit: *mut std::ffi::c_void,
) -> bool
where
    T: crate::Topicable,
{
    if sample.is_null() {
        false
    } else {
        let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };

        let sample = sample.cast::<InternalSample<'_, T>>();
        match serdata.kind() {
            crate::internal::serdata::Kind::Key => {
                let data = InternalSample::Key(serdata.key().clone());
                unsafe {
                    sample.write(data);
                }
                true
            }
            crate::internal::serdata::Kind::Data => {
                let data = InternalSample::Sample(serdata.sample().clone());
                unsafe {
                    sample.write(data);
                }
                true
            }
        }
    }
}

/// Create an untyped sertype based on provided typed [`Serdata`].
///
/// ## Safety
/// - `sertype` must be a valid, non-null pointer to a heap-allocated [`Sertype`].
pub unsafe extern "C" fn to_untyped<T>(
    serdata: *const cyclonedds_sys::ddsi_serdata,
) -> *mut cyclonedds_sys::ddsi_serdata
where
    T: crate::Topicable,
{
    let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };

    let sertype = unsafe { &*(*serdata.inner.get()).type_.cast::<Sertype<T>>() };

    let mut untyped_serdata = Box::new(Serdata::with_key_data(
        sertype,
        SampleOrKey::new_key(serdata.sample.as_ref().key().clone()),
        serdata.version,
        serdata.key_data.clone(),
    ));
    untyped_serdata.inner.get_mut().type_ = std::ptr::null_mut();

    Box::into_raw(untyped_serdata).cast()
}

///
/// ## Safety
pub unsafe extern "C" fn untyped_to_sample<T>(
    _sertype: *const cyclonedds_sys::ddsi_sertype,
    serdata: *const cyclonedds_sys::ddsi_serdata,
    sample: *mut std::ffi::c_void,
    _buffer: *mut *mut std::ffi::c_void,
    _buffer_limit: *mut std::ffi::c_void,
) -> bool
where
    T: crate::Topicable,
{
    if sample.is_null() {
        false
    } else {
        let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };

        let sample = sample.cast::<InternalSample<'_, T>>();
        match serdata.kind() {
            crate::internal::serdata::Kind::Data => unsafe {
                sample.write(InternalSample::Sample(serdata.sample().clone()));
            },
            crate::internal::serdata::Kind::Key => unsafe {
                sample.write(InternalSample::Key(serdata.key().clone()));
            },
        }
        true
    }
}

/// Deallocate a [`Serdata`].
///
/// ## Safety
/// - `serdata` must be a non-null pointer to a previously allocated [`Serdata<T>`].
/// - Cyclone DDS must call this only after the [`ddsi_serdata`][cyclonedds_sys::ddsi_serdata]
///   reference count has reached zero. After this call, no other references or serialized-data
///   loans may be used, and the pointer must not be passed to this function again.
pub unsafe extern "C" fn free<T>(serdata: *mut cyclonedds_sys::ddsi_serdata)
where
    T: crate::Topicable,
{
    let serdata = unsafe { Box::from_raw(serdata.cast::<Serdata<T>>()) };

    drop(serdata);
}

/// Writes the debug representation of a [`Serdata`] into the provided buffer.
///
/// This output relies on `T`’s [`std::fmt::Debug`] implementation to display
/// the sample held by the [`Serdata`]. At most `length` bytes are written. If
/// the formatted string is longer, the result is truncated. The buffer is
/// always null-terminated.
///
/// the return value is the number of bytes written to the buffer, **excluding**
/// the null terminator.
///
/// ## Safety
/// - `_sertype` must be either the [`Sertype<T>`] for `serdata` or the compatible type supplied by
///   Cyclone DDS when printing untyped serdata.
/// - `serdata` must be a non-null pointer to a fully-initialized [`Serdata<T>`].
/// - `buffer` must be non-null, valid for writes of `length` bytes, and `length` must be greater
///   than zero so the required trailing NULL terminator can be written.
pub unsafe extern "C" fn print<T>(
    _sertype: *const cyclonedds_sys::ddsi_sertype,
    serdata: *const cyclonedds_sys::ddsi_serdata,
    buffer: *mut std::ffi::c_char,
    length: usize,
) -> usize
where
    T: crate::Topicable,
{
    let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };

    let buffer = unsafe { std::slice::from_raw_parts_mut(buffer.cast(), length) };
    let mut cursor = std::io::Cursor::new(&mut *buffer);

    // The formatting here is best-effort so ignore a potential error when
    // writing.
    let _ = write!(cursor, "{:#?}", *serdata);

    // Ensure that whatever was written is null-terminated.
    let written = cursor
        .position()
        .try_into()
        .unwrap_or(length)
        .min(length.saturating_sub(1));

    #[allow(clippy::indexing_slicing)]
    // `written` is guaranteed to be in bounds of the buffer because the
    // cursor written comes from was a cursor  into that self-same buffer.
    {
        buffer[written] = 0;
    }

    written
}

///
/// ## Safety
pub unsafe extern "C" fn get_keyhash<T>(
    serdata: *const cyclonedds_sys::ddsi_serdata,
    keyhash: *mut cyclonedds_sys::ddsi_keyhash,
    force_md5: bool,
) where
    T: crate::Topicable,
{
    let serdata = unsafe { &*serdata.cast::<Serdata<T>>() };
    let keyhash = unsafe { &mut *keyhash };

    let result = match (&serdata.type_support, &serdata.key_data) {
        (Some(type_support), Some(key_data)) => {
            let use_md5 =
                T::IS_KEYED && (force_md5 || T::FORCE_MD5_KEYHASH || type_support.requires_md5());
            KeyHash::from_data(key_data, use_md5)
        }
        // Cyclone DDS expects that the key hash is always set, so use MD5 if the key
        // does not fit because the implementation of `CdrBounds` is incorrect.
        _ => KeyHash::from_key::<T>(serdata.sample.key(), force_md5)
            .or_else(|| KeyHash::from_key::<T>(serdata.sample.key(), true)),
    };
    if let Some(KeyHash(value)) = result {
        keyhash.value = value;
    }
}
