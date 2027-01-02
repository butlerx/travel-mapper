//! Handler attributes for Travel Mapper.
use proc_macro::TokenStream;
use quote::quote;
use syn::{
    Expr, ExprLit, FnArg, Ident, ItemFn, Lit, LitStr, Meta, ReturnType, Token,
    parse::{Parse, ParseStream},
    parse_macro_input,
};

struct Route {
    path: LitStr,
    methods: Vec<Ident>,
    tag: LitStr,
}

impl Parse for Route {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let path: LitStr = input.parse()?;
        input.parse::<Token![,]>()?;
        let mut methods = Vec::new();
        let mut tag = None;
        loop {
            let item: Ident = input.parse()?;
            match item.to_string().as_str() {
                "get" | "post" | "put" | "delete" | "patch" | "head" | "options" | "trace" => {
                    methods.push(item);
                }
                "tag" if tag.is_none() => {
                    input.parse::<Token![=]>()?;
                    tag = Some(input.parse::<LitStr>()?);
                }
                _ => {
                    return Err(syn::Error::new(
                        item.span(),
                        "expected a lowercase HTTP method or tag = \"...\"",
                    ));
                }
            }
            if input.is_empty() {
                break;
            }
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
        }
        if methods.is_empty() {
            return Err(input.error("expected at least one HTTP method"));
        }
        let tag = tag.unwrap_or_else(|| {
            let value = path.value();
            let segment = value.split('/').find(|s| !s.is_empty()).unwrap_or("root");
            LitStr::new(segment, path.span())
        });
        Ok(Self { path, methods, tag })
    }
}

/// Rust turns each `///` line into a `#[doc = "..."]` attribute.
/// Strip one space after the marker, preserving Markdown indentation.
fn operation_docs(function: &ItemFn) -> syn::Result<(String, String)> {
    let mut lines = Vec::new();
    for attr in &function.attrs {
        if attr.path().is_ident("doc")
            && let Meta::NameValue(doc) = &attr.meta
            && let Expr::Lit(ExprLit {
                lit: Lit::Str(text),
                ..
            }) = &doc.value
        {
            let line = text.value();
            lines.push(if line.trim().is_empty() {
                String::new()
            } else {
                line.strip_prefix(' ').unwrap_or(&line).to_owned()
            });
        }
    }

    let text = lines.join("\n");
    let text = text.trim();
    if text.is_empty() {
        return Err(syn::Error::new_spanned(
            &function.sig.ident,
            "add a /// summary above this API handler",
        ));
    }
    let (summary, description) = text.split_once("\n\n").unwrap_or((text, ""));
    Ok((
        summary.lines().map(str::trim).collect::<Vec<_>>().join(" "),
        description.trim_start_matches('\n').to_owned(),
    ))
}

/// Register an Axum handler and document its argument and return types.
/// The first Rustdoc paragraph is the summary. Remaining paragraphs are
/// the Markdown description. Each extractor documents its inputs, and
/// the return type supplies the responses. Use `tag = "name"` to override the URL tag.
/// For example, `#[api_route("/trips/{id}", put, post)]` registers both methods.
#[proc_macro_attribute]
pub fn api_route(args: TokenStream, item: TokenStream) -> TokenStream {
    let Route { path, methods, tag } = parse_macro_input!(args as Route);
    let function = parse_macro_input!(item as ItemFn);
    let (summary, description) = match operation_docs(&function) {
        Ok(docs) => docs,
        Err(error) => return error.into_compile_error().into(),
    };
    let handler = &function.sig.ident;
    let ReturnType::Type(_, output) = &function.sig.output else {
        return syn::Error::new_spanned(handler, "expected a concrete API return type")
            .into_compile_error()
            .into();
    };
    // Let Rust resolve extractor types, including aliases and qualified paths.
    let inputs: Vec<_> = function
        .sig
        .inputs
        .iter()
        .filter_map(|arg| match arg {
            FnArg::Typed(arg) => Some(&arg.ty),
            FnArg::Receiver(_) => None,
        })
        .collect();
    let registrations = methods.iter().map(|method| {
        quote! {
            ::inventory::submit! {
                crate::server::routes::ApiRoute {
                    path: #path,
                    tag: #tag,
                    method: stringify!(#method),
                    module: module_path!(),
                    handler: stringify!(#handler),
                    summary: #summary,
                    description: #description,
                    router: || ::axum::routing::#method(#handler),
                    docs: |op| {
                        #(<#inputs as crate::server::routes::openapi::Input>::document(op);)*
                        <#output as crate::server::routes::output::Output>::document(op);
                    },
                }
            }
        }
    });
    quote! {
        #function
        #(#registrations)*
    }
    .into()
}
