//! Generates implementations of the `CdrBounds` trait.

use proc_macro2::TokenStream;
use quote::quote;

use crate::xtype::{SerdeAttributes, reject_generics};

/// The bounds of consecutive fields.
#[derive(Debug, Default)]
struct FieldBounds {
    /// Statements that add the fields to the variable `size`.
    append: TokenStream,
    /// Expressions for the alignment of the fields.
    alignments: Vec<TokenStream>,
}

impl FieldBounds {
    fn new(fields: &syn::Fields) -> syn::Result<Self> {
        let mut bounds = Self::default();
        for field in fields {
            match SerdeAttributes::of_field(&field.attrs) {
                SerdeAttributes::Supported { is_bytes } => {
                    if is_bytes {
                        // The bytes are preceded by their length, even in an array.
                        bounds.push(&quote! { u32 });
                    }
                    let ty = &field.ty;
                    bounds.push(&quote! { #ty });
                }
                SerdeAttributes::Skipped => {}
                SerdeAttributes::Unsupported(error) => return Err(error),
            }
        }
        Ok(bounds)
    }

    fn push(&mut self, ty: &TokenStream) {
        self.append.extend(quote! {
            let size = <#ty as ::cyclonedds::cdr_bounds::CdrBounds>::append_to(size);
        });
        self.alignments.push(quote! {
            <#ty as ::cyclonedds::cdr_bounds::CdrBounds>::alignment()
        });
    }
}

/// Generates the body of `append_to` and the alignments of all of the values.
fn bounds(data: &syn::Data) -> syn::Result<(TokenStream, Vec<TokenStream>)> {
    match data {
        syn::Data::Struct(data) => {
            let FieldBounds { append, alignments } = FieldBounds::new(&data.fields)?;
            Ok((quote! { #append size }, alignments))
        }
        syn::Data::Enum(data) => {
            // The index of the variant is followed by its fields.
            let mut index = FieldBounds::default();
            index.push(&quote! { u32 });
            let FieldBounds {
                append: append_index,
                mut alignments,
            } = index;

            let mut ends = Vec::new();
            for variant in &data.variants {
                if let SerdeAttributes::Unsupported(error) =
                    SerdeAttributes::of_variant(&variant.attrs)
                {
                    return Err(error);
                }
                let fields = FieldBounds::new(&variant.fields)?;
                let append = fields.append;
                ends.push(quote! { { #append size } });
                alignments.extend(fields.alignments);
            }
            let append = quote! {
                #append_index
                let end = size;
                #(let end = ::core::cmp::Ord::max(end, #ends);)*
                end
            };
            Ok((append, alignments))
        }
        syn::Data::Union(data) => Err(syn::Error::new_spanned(
            data.union_token,
            "unions are not supported",
        )),
    }
}

pub(crate) fn expand(input: &syn::DeriveInput) -> syn::Result<TokenStream> {
    reject_generics(&input.generics)?;
    if let SerdeAttributes::Unsupported(error) = SerdeAttributes::of_plain_container(&input.attrs) {
        return Err(error);
    }

    let ident = &input.ident;
    let (append, alignments) = bounds(&input.data)?;
    Ok(quote! {
        impl ::cyclonedds::cdr_bounds::CdrBounds for #ident {
            fn max_serialized_cdr_size() -> ::cyclonedds::cdr_bounds::CdrSize {
                <Self as ::cyclonedds::cdr_bounds::CdrBounds>::append_to(
                    ::cyclonedds::cdr_bounds::CdrSize::Bounded(0),
                )
            }

            fn append_to(
                size: ::cyclonedds::cdr_bounds::CdrSize,
            ) -> ::cyclonedds::cdr_bounds::CdrSize {
                #append
            }

            fn alignment() -> usize {
                0_usize #(.max(#alignments))*
            }
        }
    })
}
