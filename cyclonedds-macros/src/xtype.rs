//! Generates implementations of the `XType` trait.

use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::spanned::Spanned;

use crate::field::Field;
pub(crate) use crate::xtype::attributes::XTypeAttributes;
use crate::xtype::attributes::{Payload, Variant};

#[expect(
    clippy::if_not_else,
    clippy::option_if_let_else,
    reason = "darling generates this code"
)]
mod attributes {
    use super::{AutoId, Extensibility};
    use crate::field::Field;

    /// The data in a variant. The attributes of the type system are only
    /// supported for the variant itself.
    #[derive(Debug, darling::FromField)]
    #[darling(attributes(dds), forward_attrs(serde))]
    pub(crate) struct Payload {
        pub(crate) ty: syn::Type,
        pub(crate) attrs: Vec<syn::Attribute>,
    }

    #[derive(Debug, darling::FromVariant)]
    #[darling(attributes(dds), forward_attrs(serde), supports(unit, newtype))]
    pub(crate) struct Variant {
        pub(crate) ident: syn::Ident,
        pub(crate) fields: darling::ast::Fields<Payload>,
        pub(crate) attrs: Vec<syn::Attribute>,

        pub(crate) id: Option<u32>,
        pub(crate) name: Option<String>,
        #[darling(default, multiple)]
        pub(crate) case: Vec<syn::Expr>,
        #[darling(default, rename = "default")]
        pub(crate) is_default: bool,
        #[darling(default)]
        pub(crate) octet: bool,
        #[darling(default)]
        pub(crate) char8: bool,
        pub(crate) bound: Option<u32>,
    }

    #[derive(Debug, darling::FromDeriveInput)]
    #[darling(
        attributes(dds),
        forward_attrs(serde),
        supports(struct_named, struct_newtype, enum_unit, enum_newtype)
    )]
    pub(crate) struct XTypeAttributes {
        pub(crate) ident: syn::Ident,
        pub(crate) generics: syn::Generics,
        pub(crate) attrs: Vec<syn::Attribute>,
        pub(crate) data: darling::ast::Data<Variant, Field>,

        pub(crate) type_name: Option<String>,
        pub(crate) extensibility: Option<Extensibility>,
        pub(crate) autoid: Option<AutoId>,
        pub(crate) bit_bound: Option<u16>,
        pub(crate) discriminator: Option<syn::Type>,
    }
}

/// The value of the `extensibility` attribute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, darling::FromMeta)]
pub(crate) enum Extensibility {
    #[default]
    Final,
    Appendable,
    Mutable,
}

impl ToTokens for Extensibility {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.extend(match self {
            Self::Final => quote! { ::cyclonedds::xtypes::Extensibility::Final },
            Self::Appendable => quote! { ::cyclonedds::xtypes::Extensibility::Appendable },
            Self::Mutable => quote! { ::cyclonedds::xtypes::Extensibility::Mutable },
        });
    }
}

/// The value of the `autoid` attribute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, darling::FromMeta)]
pub(crate) enum AutoId {
    #[default]
    Sequential,
    Hash,
}

impl ToTokens for AutoId {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        if *self == Self::Hash {
            tokens.extend(quote! { .hash_ids() });
        }
    }
}

impl Field {
    /// Whether any attribute is used that only affects the type description.
    pub(crate) const fn has_xtypes_attributes(&self) -> bool {
        self.id.is_some()
            || self.name.is_some()
            || self.must_understand
            || self.octet
            || self.char8
            || self.bound.is_some()
    }
}

/// How the attributes of serde affect the description of a type.
#[derive(Debug)]
pub(crate) enum SerdeAttributes {
    /// The serialized form matches the definition of the type.
    Supported {
        /// Whether the `serde_bytes` crate is used for the field.
        is_bytes: bool,
    },
    /// The field is omitted.
    Skipped,
    /// The serialized form is unknown.
    Unsupported(syn::Error),
}

impl SerdeAttributes {
    /// The supported attributes of structs and enums.
    const CONTAINER: &[&str] = &[
        "bound",
        "crate",
        "default",
        "deny_unknown_fields",
        "expecting",
        "rename",
        "rename_all",
        "rename_all_fields",
    ];

    /// Checks the attributes of serde given the names of those that do not have
    /// any effect on the data.
    fn parse(attrs: &[syn::Attribute], supported: &[&str]) -> Self {
        let mut is_skipped = false;
        let mut is_bytes = false;
        let result = attrs
            .iter()
            .filter(|attr| attr.path().is_ident("serde"))
            .try_for_each(|attr| {
                attr.parse_nested_meta(|meta| {
                    let mut value = None;
                    if meta.input.peek(syn::Token![=]) {
                        value = Some(meta.value()?.parse::<syn::Expr>()?);
                    } else if meta.input.peek(syn::token::Paren) {
                        let content;
                        syn::parenthesized!(content in meta.input);
                        content.parse::<TokenStream>()?;
                    }

                    let name = meta
                        .path
                        .get_ident()
                        .map_or_else(String::new, ToString::to_string);
                    if name == "skip" && supported.contains(&"skip") {
                        is_skipped = true;
                        Ok(())
                    } else if supported.contains(&name.as_str())
                        && (name != "with" || value.is_some_and(|value| is_serde_bytes(&value)))
                    {
                        is_bytes |= name == "with";
                        Ok(())
                    } else {
                        Err(meta.error(format!(
                            "the serde attribute `{name}` is not supported by this derive macro"
                        )))
                    }
                })
            });
        match result {
            Err(error) => Self::Unsupported(error),
            Ok(()) if is_skipped => Self::Skipped,
            Ok(()) => Self::Supported { is_bytes },
        }
    }

    fn of_container(attrs: &[syn::Attribute]) -> Self {
        Self::parse(attrs, Self::CONTAINER)
    }

    /// Like [`of_container`](Self::of_container), but for types that do not need a
    /// description.
    pub(crate) fn of_plain_container(attrs: &[syn::Attribute]) -> Self {
        Self::parse(attrs, &[Self::CONTAINER, &["transparent"]].concat())
    }

    pub(crate) fn of_field(attrs: &[syn::Attribute]) -> Self {
        Self::parse(
            attrs,
            &["alias", "bound", "default", "rename", "skip", "with"],
        )
    }

    fn of_payload(attrs: &[syn::Attribute]) -> Self {
        Self::parse(attrs, &["alias", "bound", "default", "rename", "with"])
    }

    pub(crate) fn of_variant(attrs: &[syn::Attribute]) -> Self {
        Self::parse(attrs, &["alias", "bound", "rename", "rename_all"])
    }
}

/// Whether the value of the `with` attribute refers to the `serde_bytes` crate,
/// which does not change the serialized form.
fn is_serde_bytes(value: &syn::Expr) -> bool {
    matches!(
        value,
        syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(path), .. })
            if path.value() == "serde_bytes"
    )
}

/// Reports an error for types with generic parameters, since each instance would
/// need its own name in the DDS type system.
pub(crate) fn reject_generics(generics: &syn::Generics) -> syn::Result<()> {
    if generics.params.is_empty() {
        Ok(())
    } else {
        Err(syn::Error::new_spanned(
            generics,
            "types with generic parameters are not supported",
        ))
    }
}

/// Generates an expression for the result of describing the type of a field.
fn describe_type(ty: &syn::Type, octet: bool, char8: bool, bound: Option<u32>) -> TokenStream {
    let bound = bound.map(|bound| quote! { .and_then(|ty| ty.with_bound(#bound)) });
    // Errors should refer to the type, but it may originate from a macro in which
    // `describer` is not visible.
    let span = ty.span().resolved_at(Span::call_site());
    let description = quote_spanned! { span => describer.describe::<#ty>() };
    match (octet, char8) {
        (true, true) => syn::Error::new_spanned(ty, "`octet` and `char8` are mutually exclusive")
            .into_compile_error(),
        (true, false) => {
            quote! {
                #description
                    .and_then(|ty| ty.with_u8_as(::cyclonedds::xtypes::Primitive::Byte))
                    #bound
            }
        }
        (false, true) => {
            quote! {
                #description
                    .and_then(|ty| ty.with_u8_as(::cyclonedds::xtypes::Primitive::Char8))
                    #bound
            }
        }
        (false, false) => quote! { #description #bound },
    }
}

/// Generates an expression that describes the type of a member and adds the
/// names to errors.
fn describe_member(
    type_name: &TokenStream,
    member: &str,
    description: &TokenStream,
) -> TokenStream {
    quote! {
        #description.map_err(|error| error.in_member(#type_name, #member))?
    }
}

/// Generates the implementation of the `XType` trait.
fn implement_xtype(ident: &syn::Ident, description: &TokenStream) -> TokenStream {
    quote! {
        impl ::cyclonedds::xtypes::XType for #ident {
            fn describe(
                describer: &mut ::cyclonedds::xtypes::Describer,
            ) -> ::core::result::Result<
                ::cyclonedds::xtypes::Type,
                ::cyclonedds::xtypes::DescribeError,
            > {
                #description
            }
        }
    }
}

/// The information that is needed to describe a struct with named fields.
#[derive(Debug)]
pub(crate) struct StructDescription<'a> {
    pub(crate) ident: &'a syn::Ident,
    pub(crate) attrs: &'a [syn::Attribute],
    pub(crate) name: TokenStream,
    pub(crate) extensibility: Extensibility,
    pub(crate) autoid: AutoId,
    pub(crate) fields: &'a [&'a Field],
}

impl StructDescription<'_> {
    fn member(&self, field: &Field) -> syn::Result<Option<TokenStream>> {
        match SerdeAttributes::of_field(&field.attrs) {
            SerdeAttributes::Supported { .. } => {}
            SerdeAttributes::Skipped if field.key => {
                return Err(syn::Error::new_spanned(
                    &field.ident,
                    "key fields can't be skipped",
                ));
            }
            SerdeAttributes::Skipped => return Ok(None),
            SerdeAttributes::Unsupported(error) => return Err(error),
        }

        let name = field.name.clone().unwrap_or_else(|| {
            field
                .ident
                .as_ref()
                .map_or_else(String::new, |ident| ident.unraw().to_string())
        });
        let ty = describe_type(&field.ty, field.octet, field.char8, field.bound);
        let ty = describe_member(&self.name, &name, &ty);
        let id = field.id.map(|id| quote! { .id(#id) });
        let key = field.key.then(|| quote! { .key() });
        let must_understand = field.must_understand.then(|| quote! { .must_understand() });
        Ok(Some(quote! {
            .member(::cyclonedds::xtypes::Member::new(#name, #ty) #id #key #must_understand)
        }))
    }

    fn description(&self) -> syn::Result<TokenStream> {
        if let SerdeAttributes::Unsupported(error) = SerdeAttributes::of_container(self.attrs) {
            return Err(error);
        }
        let members = self
            .fields
            .iter()
            .filter_map(|field| self.member(field).transpose())
            .collect::<syn::Result<Vec<_>>>()?;

        let Self {
            name,
            extensibility,
            autoid,
            ..
        } = self;
        Ok(quote! {
            let _ = &describer;
            ::cyclonedds::xtypes::Type::structure(#name, #extensibility)
                #autoid
                #(#members)*
                .build()
        })
    }
}

impl ToTokens for StructDescription<'_> {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.extend(match self.description() {
            Ok(description) => implement_xtype(self.ident, &description),
            Err(error) => error.into_compile_error(),
        });
    }
}

impl XTypeAttributes {
    fn name(&self) -> TokenStream {
        self.type_name.as_ref().map_or_else(
            || quote! { ::cyclonedds::xtypes::default_type_name::<Self>() },
            |name| quote! { #name },
        )
    }

    /// Reports an error if any of the given attributes is used.
    fn reject(&self, attributes: &[(&str, bool)], kind: &str) -> syn::Result<()> {
        attributes
            .iter()
            .find(|(_, is_used)| *is_used)
            .map_or(Ok(()), |(name, _)| {
                Err(syn::Error::new_spanned(
                    &self.ident,
                    format!("`{name}` is not supported for {kind}"),
                ))
            })
    }

    fn structure(&self, fields: &darling::ast::Fields<&Field>) -> syn::Result<TokenStream> {
        self.reject(
            &[
                ("bit_bound", self.bit_bound.is_some()),
                ("discriminator", self.discriminator.is_some()),
            ],
            "structs",
        )?;

        if let (darling::ast::Style::Tuple, [field]) = (fields.style, fields.fields.as_slice()) {
            return self.newtype(field);
        }
        Ok(StructDescription {
            ident: &self.ident,
            attrs: &self.attrs,
            name: self.name(),
            extensibility: self.extensibility.unwrap_or_default(),
            autoid: self.autoid.unwrap_or_default(),
            fields: &fields.fields,
        }
        .to_token_stream())
    }

    fn newtype(&self, field: &Field) -> syn::Result<TokenStream> {
        self.reject(
            &[
                ("type_name", self.type_name.is_some()),
                ("extensibility", self.extensibility.is_some()),
                ("autoid", self.autoid.is_some()),
                ("key", field.key),
                ("id", field.id.is_some()),
                ("name", field.name.is_some()),
                ("must_understand", field.must_understand),
            ],
            "newtype structs",
        )?;
        for attributes in [
            SerdeAttributes::parse(&self.attrs, &["bound", "crate", "rename", "transparent"]),
            SerdeAttributes::parse(&field.attrs, &["bound", "with"]),
        ] {
            if let SerdeAttributes::Unsupported(error) = attributes {
                return Err(error);
            }
        }

        let ty = describe_type(&field.ty, field.octet, field.char8, field.bound);
        Ok(implement_xtype(&self.ident, &ty))
    }

    fn enumeration(&self, variants: &[&Variant]) -> syn::Result<TokenStream> {
        self.reject(
            &[
                (
                    "mutable",
                    self.extensibility == Some(Extensibility::Mutable),
                ),
                ("autoid", self.autoid.is_some()),
                ("discriminator", self.discriminator.is_some()),
                ("id", variants.iter().any(|variant| variant.id.is_some())),
                (
                    "case",
                    variants.iter().any(|variant| !variant.case.is_empty()),
                ),
                ("octet", variants.iter().any(|variant| variant.octet)),
                ("char8", variants.iter().any(|variant| variant.char8)),
                (
                    "bound",
                    variants.iter().any(|variant| variant.bound.is_some()),
                ),
            ],
            "enums without data",
        )?;

        let type_name = self.name();
        let extensibility = self.extensibility.unwrap_or_default();
        let bit_bound = self
            .bit_bound
            .map(|bit_bound| quote! { .bit_bound(#bit_bound) });
        let literals = variants.iter().map(|variant| {
            let ident = &variant.ident;
            let name = variant.dds_name();
            let method = if variant.is_default {
                quote! { default_literal }
            } else {
                quote! { literal }
            };
            quote! {
                .#method(
                    #name,
                    i32::try_from(Self::#ident as i128)
                        .map_err(|_error| {
                            ::cyclonedds::xtypes::DescribeError::invalid(
                                "the discriminant does not fit in 32 bits",
                            )
                            .in_member(#type_name, #name)
                        })?,
                )
            }
        });
        Ok(implement_xtype(
            &self.ident,
            &quote! {
                let _ = describer;
                ::cyclonedds::xtypes::Type::enumeration(#type_name, #extensibility)
                    #bit_bound
                    #(#literals)*
                    .build()
            },
        ))
    }

    fn union(&self, variants: &[&Variant]) -> syn::Result<TokenStream> {
        self.reject(
            &[
                ("bit_bound", self.bit_bound.is_some()),
                (
                    "mutable",
                    self.extensibility == Some(Extensibility::Mutable),
                ),
            ],
            "enums with data",
        )?;

        let name = self.name();
        let extensibility = self.extensibility.unwrap_or_default();
        let autoid = self.autoid.unwrap_or_default();
        let discriminator = self.discriminator.as_ref().map_or_else(
            || quote! { describer.describe::<i32>() },
            |ty| describe_type(ty, false, false, None),
        );
        let discriminator = describe_member(&name, "discriminator", &discriminator);
        let variants = variants
            .iter()
            .zip(0_i32..)
            .map(|(variant, index)| variant.union_case(&name, index))
            .collect::<syn::Result<Vec<_>>>()?;
        Ok(implement_xtype(
            &self.ident,
            &quote! {
                let discriminator = #discriminator;
                ::cyclonedds::xtypes::Type::union(#name, #extensibility, discriminator)
                    #autoid
                    #(#variants)*
                    .build()
            },
        ))
    }

    fn expand(&self) -> syn::Result<TokenStream> {
        reject_generics(&self.generics)?;
        match self.data.as_ref() {
            darling::ast::Data::Struct(fields) => self.structure(&fields),
            darling::ast::Data::Enum(variants) => {
                for attributes in std::iter::once(SerdeAttributes::of_container(&self.attrs)).chain(
                    variants
                        .iter()
                        .map(|variant| SerdeAttributes::of_variant(&variant.attrs)),
                ) {
                    if let SerdeAttributes::Unsupported(error) = attributes {
                        return Err(error);
                    }
                }
                if variants.iter().all(|variant| variant.fields.is_unit()) {
                    self.enumeration(&variants)
                } else {
                    self.union(&variants)
                }
            }
        }
    }
}

impl Variant {
    fn dds_name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| self.ident.unraw().to_string())
    }

    /// Returns the data in the variant.
    fn payload(&self) -> Option<&Payload> {
        self.fields.fields.first()
    }

    fn union_case(&self, type_name: &TokenStream, index: i32) -> syn::Result<TokenStream> {
        let name = self.dds_name();
        let variant = match self.payload() {
            Some(payload) => {
                if let SerdeAttributes::Unsupported(error) =
                    SerdeAttributes::of_payload(&payload.attrs)
                {
                    return Err(error);
                }
                let ty = describe_type(&payload.ty, self.octet, self.char8, self.bound);
                let ty = describe_member(type_name, &name, &ty);
                quote! { ::cyclonedds::xtypes::Variant::new(#name, #ty) }
            }
            None if self.id.is_some() || self.octet || self.char8 || self.bound.is_some() => {
                return Err(syn::Error::new_spanned(
                    &self.ident,
                    "`id`, `octet`, `char8` and `bound` are not supported for variants without data",
                ));
            }
            None => quote! { ::cyclonedds::xtypes::Variant::unit(#name) },
        };
        let id = self.id.map(|id| quote! { .id(#id) });
        let default_case = self.is_default.then(|| quote! { .default_case() });
        let labels = if self.case.is_empty() && !self.is_default {
            quote! { .label(#index) }
        } else {
            let labels = self.case.iter().map(|case| match case {
                // Let the compiler check that the literal is in range.
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Int(_),
                    ..
                })
                | syn::Expr::Unary(_) => quote! { #case },
                _ => quote! {
                    i32::try_from((#case) as i128).map_err(|_error| {
                        ::cyclonedds::xtypes::DescribeError::invalid(
                            "the case does not fit in 32 bits",
                        )
                        .in_member(#type_name, #name)
                    })?
                },
            });
            quote! { #(.label(#labels))* }
        };
        Ok(quote! { .variant(#variant #id #labels #default_case) })
    }
}

impl ToTokens for XTypeAttributes {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.extend(self.expand().unwrap_or_else(syn::Error::into_compile_error));
    }
}
