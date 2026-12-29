//! Derive macros for the `Topicable`, the `XType` and the `CdrBounds` traits.

mod cdr_bounds;
mod xtype;

use darling::FromDeriveInput;
use field::Field;
use proc_macro::TokenStream;
use quote::{ToTokens, format_ident, quote};
use xtype::{Extensibility, StructDescription, XTypeAttributes};

#[expect(
    clippy::option_if_let_else,
    reason = "darling generates an if let for #[darling(default)]"
)]
mod field {
    #[derive(Debug, darling::FromField)]
    #[expect(clippy::struct_excessive_bools, reason = "these are independent flags")]
    #[darling(attributes(dds), forward_attrs(serde))]
    pub(crate) struct Field {
        pub(crate) ident: Option<syn::Ident>,
        pub(crate) ty: syn::Type,
        pub(crate) attrs: Vec<syn::Attribute>,

        #[darling(default)]
        pub(crate) key: bool,
        pub(crate) id: Option<u32>,
        pub(crate) name: Option<String>,
        pub(crate) bound: Option<u32>,
        #[darling(default)]
        pub(crate) must_understand: bool,
        #[darling(default)]
        pub(crate) octet: bool,
        #[darling(default)]
        pub(crate) char8: bool,
    }
}

#[derive(Debug, FromDeriveInput)]
#[darling(attributes(dds), forward_attrs(serde), supports(struct_named))]
struct TopicableAttributes {
    ident: syn::Ident,
    generics: syn::Generics,
    attrs: Vec<syn::Attribute>,

    data: darling::ast::Data<(), Field>,

    type_name: Option<String>,
    extensibility: Option<Extensibility>,
    autoid: Option<xtype::AutoId>,
}

impl TopicableAttributes {
    /// Generates the implementation of `XType` and of
    /// `Topicable::type_description` if the type should be described.
    ///
    /// This has to be requested with the `extensibility` attribute, because a
    /// description affects how samples are serialized and which endpoints match.
    /// The other attributes that are related to the type system are errors
    /// without it, so that they never change the serialized form implicitly.
    fn type_description(
        &self,
        fields: &[&Field],
    ) -> (
        Option<proc_macro2::TokenStream>,
        Option<proc_macro2::TokenStream>,
    ) {
        let Some(extensibility) = self.extensibility else {
            let container = self.autoid.is_some().then_some(&self.ident);
            let fields = fields
                .iter()
                .filter(|field| field.has_xtypes_attributes())
                .filter_map(|field| field.ident.as_ref());
            let errors = container
                .into_iter()
                .chain(fields)
                .map(|ident| {
                    syn::Error::new_spanned(
                        ident,
                        "attributes for the type system require `#[dds(extensibility = \"...\")]` \
                         on the topic type, which can change how samples are serialized",
                    )
                    .into_compile_error()
                })
                .collect();
            return (Some(errors), None);
        };

        let xtype = StructDescription {
            ident: &self.ident,
            attrs: &self.attrs,
            name: quote! { <Self as ::cyclonedds::Topicable>::dds_type_name().as_ref() },
            extensibility,
            autoid: self.autoid.unwrap_or_default(),
            fields,
        }
        .to_token_stream();
        let type_description = quote! {
            fn type_description() -> ::core::result::Result<
                Option<::cyclonedds::xtypes::Type>,
                ::cyclonedds::xtypes::DescribeError,
            > {
                ::cyclonedds::xtypes::describe::<Self>().map(Some)
            }
        };
        (Some(xtype), Some(type_description))
    }
}

/// Reports an error for types that can't be named without generic arguments.
///
/// The traits are only implemented for the instance that uses the defaults of
/// all of the generic parameters.
fn reject_generics_without_defaults(generics: &syn::Generics) -> syn::Result<()> {
    let has_defaults = generics.params.iter().all(|param| match param {
        syn::GenericParam::Type(param) => param.default.is_some(),
        syn::GenericParam::Const(param) => param.default.is_some(),
        syn::GenericParam::Lifetime(_) => false,
    });
    if has_defaults {
        Ok(())
    } else {
        Err(syn::Error::new_spanned(
            generics,
            "generic parameters without a default are not supported",
        ))
    }
}

/// Generates the implementation of `CdrBounds` for the key.
///
/// The bounds of a key with a description are determined from the description.
/// Do not require that the fields implement the trait in this case.
fn key_bounds(
    key_type: &syn::Ident,
    keys: &[&Field],
    is_described: bool,
) -> proc_macro2::TokenStream {
    if is_described {
        // `Topicable::Key` requires the trait, but nothing uses these values. They
        // are placeholders that are valid for every key instead of the exact bounds.
        return quote! {
            impl ::cyclonedds::cdr_bounds::CdrBounds for #key_type {
                fn max_serialized_cdr_size() -> ::cyclonedds::cdr_bounds::CdrSize {
                    ::cyclonedds::cdr_bounds::CdrSize::Unbounded
                }
                fn alignment() -> usize {
                    // The largest alignment in XCDR2.
                    4
                }
            }
        };
    }

    let append_keys = keys.iter().map(|f| {
        let t = &f.ty;
        quote! {
            let size = <#t as ::cyclonedds::cdr_bounds::CdrBounds>::append_to(size);
        }
    });
    let key_alignment_max = keys.iter().map(|f| {
        let t = &f.ty;
        quote! {
            <#t as ::cyclonedds::cdr_bounds::CdrBounds>::alignment()
        }
    });
    quote! {
        impl ::cyclonedds::cdr_bounds::CdrBounds for #key_type {
            fn max_serialized_cdr_size() -> ::cyclonedds::cdr_bounds::CdrSize {
                <Self as ::cyclonedds::cdr_bounds::CdrBounds>::append_to(
                    ::cyclonedds::cdr_bounds::CdrSize::Bounded(0),
                )
            }
            fn append_to(
                size: ::cyclonedds::cdr_bounds::CdrSize,
            ) -> ::cyclonedds::cdr_bounds::CdrSize {
                #(#append_keys)*
                size
            }
            fn alignment() -> usize {
                0 #(.max(#key_alignment_max))*
            }
        }
    }
}

fn key_struct(
    ident: &syn::Ident,
    key_type: &syn::Ident,
    keys: &[&Field],
    is_described: bool,
) -> proc_macro2::TokenStream {
    let key_field_defs = keys.iter().map(|f| {
        let n = &f.ident;
        let t = &f.ty;
        quote! { pub #n: #t }
    });
    let key_bounds = key_bounds(key_type, keys, is_described);

    let key_name = format!("Key<{ident}>");
    let key_field_names = keys.iter().map(|f| &f.ident);
    quote! {
        #[allow(non_camel_case_types, private_interfaces)]
        #[doc(hidden)]
        #[derive(Default, serde::Serialize, serde::Deserialize, Clone, PartialEq, Hash)]
        pub struct #key_type {
            #(#key_field_defs),*
        }

        impl std::fmt::Debug for #key_type {
            fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                let mut debug = f.debug_struct(#key_name);
                #(
                    debug.field(stringify!(#key_field_names), &self.#key_field_names);
                )*
                debug.finish()
            }
        }

        #key_bounds
    }
}

impl ToTokens for TopicableAttributes {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        let TopicableAttributes {
            ref ident,
            ref data,
            ref type_name,
            ref generics,
            ..
        } = *self;

        let generics = if self.extensibility.is_some() {
            xtype::reject_generics(generics)
        } else {
            reject_generics_without_defaults(generics)
        };
        if let Err(error) = generics {
            tokens.extend(error.into_compile_error());
            return;
        }

        let fields = data
            .as_ref()
            .take_struct()
            .expect("the topicable attribute only accepts structs")
            .fields;
        let (xtype, type_description) = self.type_description(&fields);
        tokens.extend(xtype);

        // Clippy warns about a struct update that does not have any effect.
        let default_fields = fields
            .iter()
            .any(|field| !field.key)
            .then(|| quote! { ..Default::default() });
        let keys = fields
            .into_iter()
            .filter(|field| field.key)
            .collect::<Vec<_>>();
        // An enum with a single variant is serialized although its size is zero, so
        // the size of the key does not determine whether a described type is keyed.
        // Types without a description keep the default, because they would not match
        // applications that use a previous version otherwise.
        let is_keyed = (self.extensibility.is_some() && !keys.is_empty()).then(|| {
            quote! { const IS_KEYED: bool = true; }
        });

        let (key_type, from_key, as_key) = if keys.is_empty() {
            (
                quote!(()),
                quote! {
                    fn from_key((): &Self::Key) -> Self {
                       Self::default()
                    }
                },
                quote! {
                    fn as_key(&self) -> Self::Key {}
                },
            )
        } else {
            let key_type = format_ident!("__cyclonedds_topicable_{}_Key", ident);
            let key_field_inits = keys.iter().map(|f| {
                let n = &f.ident;
                quote! { #n: self.#n.clone() }
            });
            let key_field_from_key = keys.iter().map(|f| {
                let n = &f.ident;
                quote! { #n: key.#n.clone() }
            });
            tokens.extend(key_struct(
                ident,
                &key_type,
                &keys,
                self.extensibility.is_some(),
            ));
            (
                quote!(#key_type),
                quote! {
                    fn from_key(key: &Self::Key) -> Self {
                        Self {
                            #(#key_field_from_key),*,
                            #default_fields
                        }
                    }
                },
                quote! {
                    fn as_key(&self) -> Self::Key {
                        Self::Key {
                            #(#key_field_inits),*
                        }
                    }
                },
            )
        };

        let dds_type_name = type_name.as_ref().map(|type_name| {
            quote! {
                fn dds_type_name() -> impl AsRef<str> {
                    #type_name
                }
            }
        });

        tokens.extend(quote! {
            impl ::cyclonedds::Topicable for #ident {
                type Key = #key_type;

                #is_keyed

                #from_key

                #as_key

                #dds_type_name

                #type_description
            }
        });
    }
}

/// Derives `Topicable` for a named-field struct.
///
/// Fields annotated with `#[dds(key)]` are collected into a generated
/// `<Name>Key` struct that implements `CdrBounds` and [`Default`]. Structs
/// with no `#[dds(key)]` fields use [`()`](primitive@unit) as their key type.
/// The topic struct must also implement [`Default`].
///
/// Generic parameters must have a default, and `Topicable` is only implemented
/// for the instance that uses all of the defaults. They are not supported in
/// combination with `#[dds(extensibility = "...")]`.
///
/// An optional `#[dds(type_name = "...")]` attribute overrides the DDS type
/// name used for topic matching. Without it, the Rust type name is used.
///
/// # Type description
///
/// By default samples are serialized as `serde` describes them. Only the XCDR1
/// data representation is supported, and readers and writers match if the names
/// of the topic and of the type are the same.
///
/// Use `#[dds(extensibility = "...")]` to describe the type to the DDS type
/// system. This implements `XType`, which enables the XCDR2 data representation
/// and optional members. The type information is published, so that readers and
/// writers only match if their types are compatible. The other attributes of the
/// [`XType`](macro@XType) derive macro for structs, apart from `type_name` and
/// `key`, can only be used in combination with it.
///
/// All of the fields have to implement `XType` in this case, and `Serialize` and
/// `Deserialize` have to be derived as well.
///
/// Describing an existing topic type can change its serialized form, in
/// particular that of [`Option`] and of types that are not `"final"`.
/// Applications which use the previous form can still match, so use a different
/// topic or type name until all of them have been updated.
///
/// # Examples
///
/// ```ignore
/// #[derive(cyclonedds::Topicable, serde::Serialize, serde::Deserialize, Default, Clone, Debug)]
/// #[dds(type_name = "MySensor")]
/// pub struct Sensor {
///     #[dds(key)]
///     pub id: u32,
///     pub value: f32,
/// }
///
/// // NOTE: this results in the following hidden type being generated:
/// // `__cyclonedds_topicable_Sensor_Key { pub id: u32 }`
/// ```
///
/// # Panics
///
/// Panics at compile time if applied to an enum, a union, a tuple struct, or
/// if `#[dds(type_name)]` is not a valid string literal.
#[proc_macro_derive(Topicable, attributes(dds))]
pub fn derive_topicable(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    TopicableAttributes::from_derive_input(&input).map_or_else(
        |e| e.write_errors().into(),
        |topicable| topicable.to_token_stream().into(),
    )
}

/// Derives `XType` for types that are nested in a topic type.
///
/// Use [`Topicable`](macro@Topicable) for the topic type itself. The type must
/// also derive `Serialize` and `Deserialize`. Generic parameters are not
/// supported.
///
/// # Structs
///
/// Structs with named fields correspond to an IDL `struct`. A struct with a
/// single unnamed field is equivalent to the type of this field.
///
/// The following attributes can be used for structs:
///
/// - `#[dds(type_name = "...")]` sets the name of the type. Without it, the Rust type name is used.
/// - `#[dds(extensibility = "...")]` is one of `"final"` (the default), `"appendable"` or
///   `"mutable"`.
/// - `#[dds(autoid = "...")]` determines how member ids are assigned. They are numbered in the order
///   of the fields with `"sequential"` (the default) or derived from the names of the members with
///   `"hash"`.
///
/// The following attributes can be used for the fields:
///
/// - `#[dds(key)]` makes the member part of the key.
/// - `#[dds(id = 1)]` sets the member id.
/// - `#[dds(name = "...")]` sets the name of the member. Without it, the name of the field is used.
/// - `#[dds(must_understand)]` makes readers discard samples if they do not know this member.
/// - `#[dds(octet)]` and `#[dds(char8)]` change the IDL type that corresponds to [`u8`], which is
///   `uint8` by default. They can also be used for fields that contain a collection of [`u8`].
/// - `#[dds(bound = 8)]` limits the number of bytes of a [`String`] or the number of elements of a
///   [`Vec`]. Writing a sample that exceeds the bound is an error.
///
/// Fields with the type [`Option`] correspond to optional members.
///
/// Fields that are missing because the writer uses a different version of the
/// type get the default value of the DDS type system, e.g. 0 or an empty string,
/// instead of the one of the [`Default`] implementation.
///
/// If a nested struct is part of the key of a topic type then only its fields
/// with `#[dds(key)]` belong to the key, or all of them if there are none. The
/// other fields do not affect which instance a key refers to, and they have a
/// default value in received keys. If the topic type is not described then all of
/// the fields belong to the key.
///
/// Types that are used in the key of a topic type without a description have to
/// implement `CdrBounds` instead, which can be derived with
/// [`CdrBounds`](macro@CdrBounds).
///
/// # Enums
///
/// Enums without any data correspond to an IDL `enum` and use the discriminants
/// as the values of the literals. The number of bits can be set with
/// `#[dds(bit_bound = 8)]` and is 32 by default. Literals can be renamed with
/// `#[dds(name = "...")]`, and `#[dds(default)]` selects the literal that is
/// used if the value is missing.
///
/// Use `#[dds(extensibility = "appendable")]` if literals may be added in later
/// versions. Otherwise readers and writers only match if their enums have the
/// same literals. Enums can't be mutable. Samples that contain a literal which
/// the reader does not know are discarded.
///
/// Enums that have at least one variant with data correspond to an IDL `union`.
/// All of the variants must have either a single unnamed field or none at all.
///
/// The following attributes can be used for unions:
///
/// - `#[dds(type_name = "...")]`, `#[dds(autoid = "...")]` and `#[dds(extensibility = "...")]` as
///   described above, except that unions can't be mutable.
/// - `#[dds(discriminator = "...")]` sets the type of the discriminator, which can be [`bool`], an
///   integer or an enum that derives `XType`. The default is [`i32`].
///
/// The following attributes can be used for the variants:
///
/// - `#[dds(case = 1)]` selects the variant for the given value of the discriminator and can be used
///   multiple times. By default the variants are numbered starting from 0.
/// - `#[dds(default)]` selects the variant for all of the values that are not used otherwise.
/// - `#[dds(id = 1)]`, `#[dds(name = "...")]`, `#[dds(octet)]`, `#[dds(char8)]` and `#[dds(bound =
///   8)]` as described above.
///
/// Variants without data can't be combined with a `#[dds(default)]` variant that
/// has data. The DDS type system has no equivalent for them, so that other
/// applications would select the default variant instead. Creating a topic
/// returns an error in this case.
///
/// Readers discard samples if no variant is selected by the discriminator, which
/// can happen even though the types match. A variant without data that has the
/// attribute `#[dds(default)]` avoids this.
///
/// The value of the discriminator is not available if more than one of them
/// selects the same variant. Unions with such a variant can't be part of a key,
/// because different instances could not be distinguished. Creating a topic
/// returns an error in this case.
///
/// # Examples
///
/// ```ignore
/// #[derive(cyclonedds::XType, serde::Serialize, serde::Deserialize)]
/// #[dds(extensibility = "appendable")]
/// enum Shape {
///     #[dds(case = 1)]
///     Circle(f64),
///     #[dds(case = 2, case = 3)]
///     Polygon(Vec<[f64; 2]>),
///     #[dds(default)]
///     None,
/// }
/// ```
#[proc_macro_derive(XType, attributes(dds))]
pub fn derive_xtype(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    XTypeAttributes::from_derive_input(&input).map_or_else(
        |e| e.write_errors().into(),
        |xtype| xtype.to_token_stream().into(),
    )
}

/// Derives `CdrBounds` for types that are used in the key of a topic type.
///
/// This is only needed if the topic type has no description, i.e. if it does not
/// use `#[dds(extensibility = "...")]`.
///
/// This supports structs and enums that derive `Serialize`. All of the fields
/// have to implement `CdrBounds` as well, except for those with `#[serde(skip)]`.
/// Other attributes of serde that change the serialized form are rejected, apart
/// from `#[serde(with = "serde_bytes")]`. Implement the trait manually in this case
/// and for recursive types. Generic parameters are not supported.
///
/// # Examples
///
/// ```ignore
/// use cyclonedds::cdr_bounds::CdrBounds;
///
/// #[derive(CdrBounds, serde::Serialize, serde::Deserialize, Default, Clone, Debug, PartialEq, Hash)]
/// struct Location {
///     building: u32,
///     floor: i8,
/// }
/// ```
#[proc_macro_derive(CdrBounds)]
pub fn derive_cdr_bounds(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as syn::DeriveInput);
    cdr_bounds::expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    #[test]
    fn test_derive_parses_key_fields() {
        let input = parse_quote! {
            struct Sensor {
                #[dds(key)]
                pub id1: u32,
                pub value: f32,
                #[dds(key)]
                pub id2: u32,
            }
        };
        let attributes = TopicableAttributes::from_derive_input(&input).unwrap();
        let fields = attributes.data.take_struct().unwrap();
        let keys: Vec<_> = fields
            .fields
            .iter()
            .filter(|f| f.key)
            .map(|field| field.ident.as_ref().unwrap().to_string())
            .collect();
        assert_eq!(keys, ["id1", "id2"]);
    }

    #[test]
    fn test_derive_parses_type_name() {
        let input = parse_quote! {
            #[dds(type_name = "MySensor")]
            struct Sensor {
                pub id1: u32,
                pub value: f32,
            }
        };
        let attributes = TopicableAttributes::from_derive_input(&input).unwrap();
        assert_eq!(attributes.type_name.as_deref(), Some("MySensor"));
    }

    #[test]
    fn test_derive_double_type_name_fails() {
        let input = parse_quote! {
            #[dds(type_name = "MySensor1")]
            #[dds(type_name = "MySensor2")]
            struct Sensor {
                pub id1: u32,
                pub value: f32,
            }
        };
        let error = TopicableAttributes::from_derive_input(&input).unwrap_err();
        assert_eq!(
            format!("{error}"),
            format!("{}", darling::Error::duplicate_field("type_name"))
        );
    }

    #[test]
    fn test_derive_reject_tuple_struct() {
        let input = parse_quote! {
            struct Sensor ( pub u32, pub f32, pub u32 );
        };
        let error = TopicableAttributes::from_derive_input(&input).unwrap_err();
        assert_eq!(
            format!("{error}"),
            format!(
                "{}",
                darling::Error::unsupported_shape_with_expected("unnamed fields", &"named fields")
            )
        );
    }
}
