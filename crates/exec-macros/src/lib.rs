//! Attribute macros for `exec-core`: `#[main]` and `#[test]` for
//! `async fn`s running on the estate executor.
//!
//! Re-exported as `exec_core::{main, test}` behind the `macros` feature.
//! The generated code refers to the crate as `::exec_core`, so the
//! macros are for downstream users (and doctests), not for exec-core's
//! own unit tests.

use proc_macro::TokenStream;
use quote::quote;
use syn::parse_macro_input;
use syn::ItemFn;

fn wrap(item: TokenStream, is_test: bool) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);
    if func.sig.asyncness.is_none() {
        return syn::Error::new_spanned(func.sig.fn_token, "expected `async fn`")
            .to_compile_error()
            .into();
    }
    let mut func = func;
    func.sig.asyncness = None;
    let attrs = &func.attrs;
    let vis = &func.vis;
    let sig = &func.sig;
    let block = &func.block;
    let test_attr = if is_test {
        quote! { #[::core::prelude::v1::test] }
    } else {
        quote! {}
    };
    quote! {
        #test_attr
        #(#attrs)*
        #vis #sig {
            let mut __exec_executor = ::exec_core::Executor::new();
            __exec_executor.block_on(async move #block)
        }
    }
    .into()
}

/// Runs an `async fn main` on the estate executor:
/// `#[exec_core::main] async fn main() { ... }`.
#[proc_macro_attribute]
pub fn main(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "no arguments supported")
            .to_compile_error()
            .into();
    }
    wrap(item, false)
}

/// Turns an `async fn` into a `#[test]` running on the estate executor:
/// `#[exec_core::test] async fn works() { ... }`.
#[proc_macro_attribute]
pub fn test(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return syn::Error::new(proc_macro2::Span::call_site(), "no arguments supported")
            .to_compile_error()
            .into();
    }
    wrap(item, true)
}
