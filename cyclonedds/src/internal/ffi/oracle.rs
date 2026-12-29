//! Uses the serializer of Cyclone DDS as a reference in tests.

use std::ffi::c_void;

use super::type_object::TopicDescriptor;
use crate::xtypes::{Type, Version};

const ALLOCATOR: *const cyclonedds_sys::dds_cdrstream_allocator =
    &raw const cyclonedds_sys::dds_cdrstream_default_allocator;

const fn encoding(version: Version) -> cyclonedds_sys::dds_cdr_enc_version {
    match version {
        Version::Xcdr1 => cyclonedds_sys::dds_cdr_enc_version_DDSI_RTPS_CDR_ENC_VERSION_1,
        Version::Xcdr2 => cyclonedds_sys::dds_cdr_enc_version_DDSI_RTPS_CDR_ENC_VERSION_2,
    }
}

/// Returns the encodings that Cyclone DDS adds to the `QoS` of a topic if none are
/// specified.
///
/// The functions that determine them directly are not exported by shared
/// libraries.
fn representations(
    participant: cyclonedds_sys::dds_entity_t,
    descriptor: &TopicDescriptor,
) -> Vec<Version> {
    let representations = unsafe {
        let topic = cyclonedds_sys::dds_create_topic(
            participant,
            descriptor.0,
            c"representations".as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        assert!(topic > 0, "{topic}");
        let qos = cyclonedds_sys::dds_create_qos();
        assert_eq!(cyclonedds_sys::dds_get_qos(topic, qos), 0);
        let representations = super::tests::data_representation(&*qos);
        cyclonedds_sys::dds_delete_qos(qos);
        assert_eq!(cyclonedds_sys::dds_delete(topic), 0);
        representations
    };
    representations
        .into_iter()
        .map(|representation| match u32::try_from(representation) {
            Ok(cyclonedds_sys::DDS_DATA_REPRESENTATION_XCDR1) => Version::Xcdr1,
            Ok(cyclonedds_sys::DDS_DATA_REPRESENTATION_XCDR2) => Version::Xcdr2,
            _ => panic!("unexpected data representation {representation}"),
        })
        .collect()
}

/// The serializer of Cyclone DDS for a type that is registered in the domain of
/// a participant.
pub(crate) struct Oracle {
    desc: cyclonedds_sys::dds_cdrstream_desc,
    /// Owns the memory that `desc` refers to.
    topic: TopicDescriptor,
    representations: Vec<Version>,
}

impl Oracle {
    pub(crate) fn new(participant: cyclonedds_sys::dds_entity_t, ty: &Type) -> Self {
        let topic = TopicDescriptor::new(participant, ty).expect("the type should be valid");
        let mut desc = cyclonedds_sys::dds_cdrstream_desc::default();
        let result =
            unsafe { cyclonedds_sys::dds_cdrstream_desc_from_topic_desc(&raw mut desc, topic.0) };
        assert_eq!(result, 0);
        let representations = representations(participant, &topic);
        Self {
            desc,
            topic,
            representations,
        }
    }

    /// The encodings that can be used for the type, starting with the default.
    pub(crate) fn representations(&self) -> &[Version] {
        &self.representations
    }

    /// Whether the encoding can be used for the type.
    pub(crate) fn supports(&self, version: Version) -> bool {
        self.representations.contains(&version)
    }

    /// Checks the payload of a sample or a key and converts it to the native
    /// byte order. Returns [`None`] if it is invalid.
    pub(crate) fn normalize(
        &self,
        payload: &[u8],
        swap: bool,
        version: Version,
        just_key: bool,
    ) -> Option<Vec<u8>> {
        // Make sure that the data is aligned.
        let mut buffer = vec![0_u64; payload.len() / 8 + 1];
        unsafe {
            std::ptr::copy_nonoverlapping(
                payload.as_ptr(),
                buffer.as_mut_ptr().cast(),
                payload.len(),
            );
        }
        let mut size = 0;
        let result = unsafe {
            cyclonedds_sys::dds_stream_normalize(
                buffer.as_mut_ptr().cast(),
                payload.len().try_into().unwrap(),
                swap,
                encoding(version),
                &raw const self.desc,
                just_key,
                &raw mut size,
            )
        };
        (result == cyclonedds_sys::dds_stream_normalize_result_DDS_STREAM_NORMALIZE_SUCCESS).then(
            || {
                unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size as usize) }
                    .to_vec()
            },
        )
    }

    /// Deserializes the payload of a sample and passes the result.
    pub(crate) fn with_sample<R>(
        &self,
        payload: &[u8],
        version: Version,
        f: impl FnOnce(*mut c_void) -> R,
    ) -> R {
        let payload = self
            .normalize(payload, false, version, false)
            .expect("the payload should be valid");
        let mut sample = vec![0_u64; self.desc.size as usize / 8 + 1];
        let sample = sample.as_mut_ptr().cast();
        Self::with_input(&payload, version, |input| unsafe {
            cyclonedds_sys::dds_stream_read_sample(input, sample, ALLOCATOR, &raw const self.desc);
        });
        let result = f(sample);
        unsafe {
            cyclonedds_sys::dds_stream_free_sample(sample, ALLOCATOR, self.desc.ops.ops);
        }
        result
    }

    /// Deserializes and serializes the payload of a sample.
    pub(crate) fn round_trip(&self, payload: &[u8], version: Version) -> Vec<u8> {
        self.with_sample(payload, version, |sample| self.write(sample, version))
    }

    /// Serializes a sample.
    fn write(&self, sample: *const c_void, version: Version) -> Vec<u8> {
        Self::output(version, |output| unsafe {
            assert!(cyclonedds_sys::dds_stream_write_sample(
                output,
                ALLOCATOR,
                sample,
                &raw const self.desc
            ));
        })
    }

    /// Extracts the serialized key from the payload of a sample.
    pub(crate) fn key(&self, payload: &[u8], version: Version) -> Vec<u8> {
        Self::with_input(payload, version, |input| {
            Self::output(version, |output| unsafe {
                assert!(cyclonedds_sys::dds_stream_extract_key_from_data(
                    input,
                    output,
                    ALLOCATOR,
                    &raw const self.desc
                ));
            })
        })
    }

    /// Computes the data for the key hash from the payload of a key.
    pub(crate) fn key_hash_data(&self, key: &[u8], version: Version) -> Vec<u8> {
        Self::with_input(key, version, |input| {
            Self::output(Version::Xcdr2, |output| unsafe {
                cyclonedds_sys::dds_stream_extract_keyBE_from_key(
                    input,
                    output.cast(),
                    cyclonedds_sys::dds_cdr_key_serialization_kind_DDS_CDR_KEY_SERIALIZATION_KEYHASH,
                    ALLOCATOR,
                    &raw const self.desc,
                );
            })
        })
    }

    fn with_input<R>(
        payload: &[u8],
        version: Version,
        f: impl FnOnce(*mut cyclonedds_sys::dds_istream_t) -> R,
    ) -> R {
        let mut buffer = vec![0_u64; payload.len() / 8 + 1];
        let mut input = cyclonedds_sys::dds_istream_t::default();
        unsafe {
            std::ptr::copy_nonoverlapping(
                payload.as_ptr(),
                buffer.as_mut_ptr().cast(),
                payload.len(),
            );
            cyclonedds_sys::dds_istream_init(
                &raw mut input,
                payload.len().try_into().unwrap(),
                buffer.as_ptr().cast(),
                encoding(version),
            );
        }
        f(&raw mut input)
    }

    fn output(version: Version, f: impl FnOnce(*mut cyclonedds_sys::dds_ostream_t)) -> Vec<u8> {
        let mut output = cyclonedds_sys::dds_ostream_t::default();
        unsafe {
            cyclonedds_sys::dds_ostream_init(&raw mut output, ALLOCATOR, 0, encoding(version));
        }
        f(&raw mut output);
        let result = if output.m_index == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(output.m_buffer, output.m_index as usize) }.to_vec()
        };
        unsafe { cyclonedds_sys::dds_ostream_fini(&raw mut output, ALLOCATOR) };
        result
    }
}

/// A topic, a reader and a writer which are created with the C API.
pub(crate) struct Endpoints<'a> {
    oracle: &'a Oracle,
    reader: cyclonedds_sys::dds_entity_t,
    writer: cyclonedds_sys::dds_entity_t,
}

impl<'a> Endpoints<'a> {
    pub(crate) fn new(
        participant: cyclonedds_sys::dds_entity_t,
        oracle: &'a Oracle,
        name: &str,
        qos: &cyclonedds_sys::dds_qos_t,
    ) -> Self {
        let name = std::ffi::CString::new(name).unwrap();
        let listener = std::ptr::null();
        unsafe {
            let topic = cyclonedds_sys::dds_create_topic(
                participant,
                oracle.topic.0,
                name.as_ptr(),
                qos,
                listener,
            );
            assert!(topic > 0, "{topic}");
            let reader = cyclonedds_sys::dds_create_reader(participant, topic, qos, listener);
            assert!(reader > 0, "{reader}");
            let writer = cyclonedds_sys::dds_create_writer(participant, topic, qos, listener);
            assert!(writer > 0, "{writer}");
            Self {
                oracle,
                reader,
                writer,
            }
        }
    }

    /// Writes a sample given its payload.
    pub(crate) fn write(&self, payload: &[u8], version: Version) {
        let result = self.oracle.with_sample(payload, version, |sample| unsafe {
            cyclonedds_sys::dds_write(self.writer, sample)
        });
        assert_eq!(result, 0);
    }

    /// Disposes the instance of a sample given the payload of the sample.
    pub(crate) fn dispose(&self, payload: &[u8], version: Version) {
        let result = self.oracle.with_sample(payload, version, |sample| unsafe {
            cyclonedds_sys::dds_dispose(self.writer, sample)
        });
        assert_eq!(result, 0);
    }

    /// Takes a sample without data and returns the state of its instance.
    pub(crate) fn take_instance_state(&self) -> Option<cyclonedds_sys::dds_instance_state_t> {
        let mut sample = std::ptr::null_mut();
        let mut info = cyclonedds_sys::dds_sample_info_t::default();
        unsafe {
            let count = cyclonedds_sys::dds_take(self.reader, &raw mut sample, &raw mut info, 1, 1);
            assert!(count >= 0, "{count}");
            if count == 0 {
                return None;
            }
            assert!(!info.valid_data);
            assert_eq!(
                cyclonedds_sys::dds_return_loan(self.reader, &raw mut sample, count),
                0
            );
        }
        Some(info.instance_state)
    }

    /// Takes a sample and returns its payload.
    pub(crate) fn take(&self, version: Version) -> Option<Vec<u8>> {
        let mut sample = std::ptr::null_mut();
        let mut info = cyclonedds_sys::dds_sample_info_t::default();
        unsafe {
            let count = cyclonedds_sys::dds_take(self.reader, &raw mut sample, &raw mut info, 1, 1);
            assert!(count >= 0, "{count}");
            if count == 0 {
                return None;
            }
            assert!(info.valid_data);
            let payload = self.oracle.write(sample, version);
            assert_eq!(
                cyclonedds_sys::dds_return_loan(self.reader, &raw mut sample, count),
                0
            );
            Some(payload)
        }
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        unsafe { cyclonedds_sys::dds_cdrstream_desc_fini(&raw mut self.desc, ALLOCATOR) };
    }
}
