//! Computes the layout of values with a fixed serialized size, which is needed
//! to determine and to interpret key hashes.

use crate::cdr_bounds::Padding;
use crate::xtypes::schema::{StructMember, UnionCase, UnionType};
use crate::xtypes::{DescribeError, StructType, Type, TypeKind, Version};

type Result<T, E = DescribeError> = std::result::Result<T, E>;

/// The number of bytes in a key hash.
const KEY_HASH_SIZE: usize = 16;

/// The number of bytes in the length of a value.
const LENGTH_SIZE: usize = 4;

/// Types with a maximum serialized size that is larger than this are considered to be
/// unbounded in order to limit the time that is needed to compute the size.
const MAX_SIZE: usize = 1 << 16;

/// Returns the largest offset at which a value that starts at `offset` can end in
/// a key hash or [`None`] if there is no upper bound.
///
/// All structs and unions in a key hash are serialized as if they were final and
/// the members of structs are ordered by their id. This is the "key holder" in
/// RTPS 2.5, 9.6.4.8.
fn end_of(ty: &Type, offset: usize) -> Option<usize> {
    let after = |size: usize| offset.with_padding(size.min(Version::Xcdr2.max_alignment())) + size;

    let end = match &ty.0 {
        TypeKind::Primitive(primitive) => after(primitive.size()),
        TypeKind::Enum(ty) => after(ty.size()),
        TypeKind::String(bound) => after(LENGTH_SIZE)
            .checked_add(1)?
            .checked_add(usize::try_from((*bound)?).ok()?)?,
        TypeKind::Sequence(element, bound) => {
            let start = if element.is_primitive() {
                after(LENGTH_SIZE)
            } else {
                after(LENGTH_SIZE) + LENGTH_SIZE
            };
            end_of_elements(element, usize::try_from((*bound)?).ok()?, start)?
        }
        TypeKind::Array(..) => {
            let (element, length) = flatten_array(ty)?;
            let start = if element.is_primitive() {
                offset
            } else {
                after(LENGTH_SIZE)
            };
            end_of_elements(element, length, start)?
        }
        TypeKind::Struct(ty) => key_holder_order(ty)
            .into_iter()
            .filter_map(|index| ty.members.get(index))
            .try_fold(offset, |offset, member| {
                // Optional members can't be part of a key.
                (!member.is_optional).then(|| end_of(&member.ty, offset))?
            })?,
        TypeKind::Union(ty) => {
            let discriminator_end = end_of(&ty.discriminator, offset)?;
            ty.cases
                .iter()
                .filter_map(|case| case.ty.as_ref())
                .try_fold(discriminator_end, |end, ty| {
                    Some(end.max(end_of(ty, discriminator_end)?))
                })?
        }
        TypeKind::Optional(_) => return None,
    };
    Some(end).filter(|end| *end <= MAX_SIZE)
}

fn end_of_elements(element: &Type, length: usize, start: usize) -> Option<usize> {
    (0..length).try_fold(start, |offset, _index| end_of(element, offset))
}

/// Returns the indices of the members of a struct in the order in which they
/// appear in a key hash.
pub(crate) fn key_holder_order(ty: &StructType) -> Vec<usize> {
    let mut members: Vec<_> = ty
        .members
        .iter()
        .enumerate()
        .filter(|(_, member)| !member.is_omitted)
        .map(|(index, member)| (member.id, index))
        .collect();
    members.sort_unstable();
    members.into_iter().map(|(_, index)| index).collect()
}

/// Returns the type and the total number of the elements of a possibly
/// multi-dimensional array, unless there are too many of them.
fn flatten_array(ty: &Type) -> Option<(&Type, usize)> {
    match &ty.0 {
        TypeKind::Array(element, length) => {
            let (element, inner) = flatten_array(element)?;
            let length = usize::try_from(*length).ok()?.checked_mul(inner)?;
            (length <= MAX_SIZE).then_some((element, length))
        }
        _ => Some((ty, 1)),
    }
}

/// Describes how the key of a topic type is serialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyLayout {
    /// A struct that consists of the key members of the topic type.
    pub(crate) ty: Type,
    /// Whether the key always fits in a key hash. The key hash is an MD5 digest
    /// otherwise.
    pub(crate) fits_key_hash: bool,
}

impl KeyLayout {
    /// Determines the layout of the key of `ty` if there is one.
    ///
    /// # Errors
    ///
    /// Returns an error if the key contains optional members or a union whose
    /// discriminator can't be restored from the selected variant.
    pub(crate) fn new(ty: &StructType) -> Result<Option<Self>> {
        let members: Vec<_> = ty
            .members
            .iter()
            .filter(|member| member.is_key)
            .map(|member| key_member(ty, member))
            .collect::<Result<_>>()?;
        if members.is_empty() {
            return Ok(None);
        }
        let ty = Type(TypeKind::Struct(StructType {
            name: ty.name.clone(),
            extensibility: ty.extensibility,
            hash_ids: ty.hash_ids,
            members,
        }));
        Ok(Some(Self {
            fits_key_hash: end_of(&ty, 0).is_some_and(|size| size <= KEY_HASH_SIZE),
            ty,
        }))
    }
}

/// Reduces the type of a member of a key to the data that belongs to the key.
fn key_member(parent: &StructType, member: &StructMember) -> Result<StructMember> {
    let ty = if member.is_optional {
        Err(optional_key())
    } else {
        key_type(&member.ty)
    }
    .map_err(|error| error.in_member(&parent.name, &member.name))?;
    Ok(StructMember {
        ty,
        ..member.clone()
    })
}

fn optional_key() -> DescribeError {
    DescribeError::unsupported("optional members can't be part of a key")
}

/// Omits the members of nested structs that do not belong to the key. If none
/// of the members of a struct are marked as a key then all of them are used.
fn key_type(ty: &Type) -> Result<Type> {
    let nested = |ty: &Type| key_type(ty).map(Box::new);
    Ok(Type(match &ty.0 {
        TypeKind::Primitive(_) | TypeKind::Enum(_) | TypeKind::String(_) => ty.0.clone(),
        TypeKind::Sequence(element, bound) => TypeKind::Sequence(nested(element)?, *bound),
        TypeKind::Array(element, length) => TypeKind::Array(nested(element)?, *length),
        TypeKind::Struct(ty) => {
            let has_keys = ty.members.iter().any(|member| member.is_key);
            let members = ty
                .members
                .iter()
                .map(|member| {
                    if has_keys && !member.is_key {
                        Ok(StructMember {
                            is_omitted: true,
                            ..member.clone()
                        })
                    } else {
                        key_member(ty, member)
                    }
                })
                .collect::<Result<_>>()?;
            TypeKind::Struct(StructType {
                members,
                ..ty.clone()
            })
        }
        // The Rust type does not contain the discriminator, so that different
        // keys would become equal.
        TypeKind::Union(ty) if !ty.has_unique_discriminators() => {
            return Err(DescribeError::invalid(
                "a union in a key must not have variants that are selected by more than one value \
                 of the discriminator",
            )
            .in_type(&ty.name));
        }
        TypeKind::Union(ty) => {
            let cases = ty
                .cases
                .iter()
                .map(|case| {
                    Ok(UnionCase {
                        ty: case.ty.as_ref().map(key_type).transpose()?,
                        ..case.clone()
                    })
                })
                .collect::<Result<_>>()?;
            TypeKind::Union(UnionType {
                cases,
                ..ty.clone()
            })
        }
        TypeKind::Optional(_) => return Err(optional_key()),
    }))
}
