//! The attribute macros of the Gnoblin plugin SDK.
//!
//! `#[gnoblin::main]` turns an ordinary function into a plugin's entry function. The function stays as the author wrote it; the
//! macro adds the one symbol a plugin's library exports, `gnoplugin_entry_v1`, and the descriptor behind it. Everything the descriptor
//! points at lives in `gnoblin-core` (its `__private` module), which the expansion names through the `gnoblin` crate a plugin
//! depends on (`::gnoblin::__private`), so the macro emits no `unsafe` and no logic of its own.
//!
//! ```ignore
//! #[gnoblin::main]
//! fn main(g: &gnoblin::Gnoblin) {
//!     g.log("hello from a plugin");
//! }
//! ```
//!
//! The function takes `&Gnoblin` and returns `()` or `Result<(), E>` for any `E: Display`. An `Err` fails the load and its
//! text is shown to the user.
//!
//! The handle the function receives lives as long as the plugin's generation, so the macro reads `g: &Gnoblin` as
//! `g: &'static Gnoblin`: a closure may keep `g` without cloning it. (A callback the plugin gives the root receives the root as its
//! first argument, so it seldom needs to.) That is the one edit the macro makes to the function's signature; everything else is left as
//! written.
//!
//! The same source builds a program plugin: a binary crate whose `gnoblin` dependency turns on the `program` feature. There the macro
//! also writes the program's `fn main`, which connects to the compositor and runs the entry function, so an entry function called
//! `main` is renamed to make room for it.
//!
//! `#[gnoblin::export("name")]` turns a function into a `gnoblin::Export` of the same name, which the plugin registers with
//! `g.export(f)` when it starts. A `call` shortcut in `config.kdl` and `gnoblinctl plugin call NAME [ARGS]` reach it by `name`.
//! Nothing is registered by the attribute alone: a plugin's library may run no code when it is loaded, and the workspace forbids
//! the `unsafe` a load-time registration would need.
//!
//! ```ignore
//! #[gnoblin::export("osd::show")]
//! fn show(g: &gnoblin::Gnoblin, args: &[gnoblin::Val]) -> gnoblin::Result<gnoblin::Val> {
//!     g.log(&format!("osd: {:?}", args));
//!     Ok(gnoblin::Val::Bool(true))
//! }
//!
//! #[gnoblin::main]
//! fn main(g: &gnoblin::Gnoblin) -> gnoblin::Result<()> {
//!     g.export(show)?;
//!     Ok(())
//! }
//! ```
//!
//! The macros are written against `proc_macro` alone, with no `syn`, so the SDK's build graph stays small: they read the
//! function's name and nothing else, and leave type checking to the compiler.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, TokenStream, TokenTree};

/// Makes the function an export: a `const` of the function's name holding a `gnoblin::Export` under `name`, which the plugin
/// registers with `g.export(f)`.
///
/// The function takes the root (`&Gnoblin`, read as `&'static Gnoblin` as for `#[gnoblin::main]`) and the caller's arguments
/// (`&[Val]`), and returns `Res<Val>`: the answer the caller reads, or the failure whose words it reads. Its doc comments and
/// visibility move to the `const`.
#[proc_macro_attribute]
pub fn export(args: TokenStream, item: TokenStream) -> TokenStream {
    let name = match export_name(args) {
        Ok(name) => name,
        Err(message) => return compile_error(message),
    };
    let parts = match export_parts(item) {
        Ok(parts) => parts,
        Err(message) => return compile_error(message),
    };
    let mut body = static_handle(parts.function);
    body.extend(tokens("::gnoblin::Export::new"));
    body.extend([TokenTree::Group(Group::new(
        Delimiter::Parenthesis,
        [
            TokenTree::Literal(name),
            TokenTree::Punct(Punct::new(',', Spacing::Alone)),
            TokenTree::Ident(parts.ident.clone()),
        ]
        .into_iter()
        .collect(),
    ))]);
    let mut output = parts.docs;
    output.extend(tokens("#[allow(non_upper_case_globals)]"));
    output.extend(parts.visibility);
    output.extend(tokens("const"));
    output.extend([TokenTree::Ident(parts.ident)]);
    output.extend(tokens(": ::gnoblin::Export ="));
    output.extend([TokenTree::Group(Group::new(Delimiter::Brace, body))]);
    output.extend(tokens(";"));
    output
}

/// The one string literal `#[gnoblin::export]` takes: the name the function is exported as.
fn export_name(args: TokenStream) -> Result<Literal, &'static str> {
    const USAGE: &str = "#[gnoblin::export] takes the export's name: #[gnoblin::export(\"osd::show\")]";
    let mut tokens = args.into_iter();
    let (Some(TokenTree::Literal(name)), None) = (tokens.next(), tokens.next()) else {
        return Err(USAGE);
    };
    let text = name.to_string();
    if !text.starts_with('"') {
        return Err(USAGE);
    }
    if text == "\"\"" {
        return Err("#[gnoblin::export] needs a name that is not empty");
    }
    Ok(name)
}

/// A function marked `#[gnoblin::export]`, taken apart: its doc comments and visibility (they belong to the `const`), its name,
/// and the function itself with the rest of its attributes.
struct ExportParts {
    docs: TokenStream,
    visibility: TokenStream,
    ident: Ident,
    function: TokenStream,
}

fn export_parts(item: TokenStream) -> Result<ExportParts, &'static str> {
    let tokens: Vec<TokenTree> = item.into_iter().collect();
    let mut parts = ExportParts {
        docs: TokenStream::new(),
        visibility: TokenStream::new(),
        ident: Ident::new("export", proc_macro::Span::call_site()),
        function: TokenStream::new(),
    };
    let mut index = 0;
    let mut named = false;
    while index < tokens.len() {
        match &tokens[index] {
            TokenTree::Punct(punct) if punct.as_char() == '#' && !named => {
                let Some(TokenTree::Group(group)) = tokens.get(index + 1) else {
                    return Err(
                        "#[gnoblin::export] applies to a function: `fn show(g: &Gnoblin, args: &[Val]) -> Res<Val>`",
                    );
                };
                let is_doc = matches!(group.stream().into_iter().next(), Some(TokenTree::Ident(ident)) if ident.to_string() == "doc");
                let target = if is_doc { &mut parts.docs } else { &mut parts.function };
                target.extend(tokens[index..index + 2].iter().cloned());
                index += 2;
                continue;
            }
            TokenTree::Ident(ident) if ident.to_string() == "pub" && !named => {
                parts.visibility.extend([tokens[index].clone()]);
                if let Some(TokenTree::Group(group)) = tokens.get(index + 1)
                    && group.delimiter() == Delimiter::Parenthesis
                {
                    parts.visibility.extend([tokens[index + 1].clone()]);
                    index += 1;
                }
                index += 1;
                continue;
            }
            TokenTree::Ident(ident) if ident.to_string() == "async" && !named => {
                return Err("#[gnoblin::export] cannot be async: an export answers before the call returns");
            }
            TokenTree::Ident(ident) if ident.to_string() == "fn" && !named => {
                let Some(TokenTree::Ident(name)) = tokens.get(index + 1) else {
                    return Err("#[gnoblin::export] must be on a function with a name");
                };
                if matches!(tokens.get(index + 2), Some(TokenTree::Punct(punct)) if punct.as_char() == '<') {
                    return Err("#[gnoblin::export] cannot be generic");
                }
                parts.ident = name.clone();
                named = true;
            }
            _ => {}
        }
        parts.function.extend([tokens[index].clone()]);
        index += 1;
    }
    if named {
        Ok(parts)
    } else {
        Err("#[gnoblin::export] applies to a function: `fn show(g: &Gnoblin, args: &[Val]) -> Res<Val>`")
    }
}

/// Fixed source text as tokens.
fn tokens(source: &str) -> TokenStream {
    source.parse().unwrap_or_default()
}

/// Marks the function that starts a plugin.
///
/// Exactly one function per plugin crate carries it. The generated entry point records the function, and the SDK calls it
/// once per generation on the host thread with the generation's `Gnoblin` handle. In a program plugin the macro also writes the
/// program's `fn main` (through `::gnoblin::__program_main!`, which is empty for a native plugin).
#[proc_macro_attribute]
pub fn main(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return compile_error("#[gnoblin::main] takes no arguments");
    }
    let written = match function_name(&item) {
        Ok(name) => name,
        Err(message) => return compile_error(message),
    };
    // A program's `fn main` is the program's: an entry function of that name moves aside.
    let (name, item) = if written == "main" {
        (ENTRY_MAIN.to_owned(), renamed(item, ENTRY_MAIN))
    } else {
        (written, item)
    };
    let generated = entry_source(&name);
    let mut output = static_handle(item);
    match generated.parse::<TokenStream>() {
        Ok(tokens) => output.extend(tokens),
        Err(error) => return compile_error(&format!("#[gnoblin::main] generated invalid code: {error}")),
    }
    output
}

/// What an entry function called `main` is renamed to.
const ENTRY_MAIN: &str = "__gnoblin_main";

/// `item` with the name after its first `fn` replaced by `to`.
fn renamed(item: TokenStream, to: &str) -> TokenStream {
    let mut after_fn = false;
    let mut done = false;
    item.into_iter()
        .map(|token| match token {
            TokenTree::Ident(ident) if !done && after_fn => {
                done = true;
                TokenTree::Ident(Ident::new(to, ident.span()))
            }
            TokenTree::Ident(ident) if !done && ident.to_string() == "fn" => {
                after_fn = true;
                TokenTree::Ident(ident)
            }
            other => other,
        })
        .collect()
}

/// The name of the function the attribute is on, or why the attribute does not apply.
fn function_name(item: &TokenStream) -> Result<String, &'static str> {
    let mut tokens = item.clone().into_iter();
    while let Some(token) = tokens.next() {
        let TokenTree::Ident(ident) = token else { continue };
        match ident.to_string().as_str() {
            "async" => return Err("#[gnoblin::main] cannot be async: a plugin's entry function runs to completion"),
            "fn" => {
                let Some(TokenTree::Ident(name)) = tokens.next() else {
                    return Err("#[gnoblin::main] must be on a function with a name");
                };
                if matches!(tokens.next(), Some(TokenTree::Punct(punct)) if punct.as_char() == '<') {
                    return Err("#[gnoblin::main] cannot be generic");
                }
                return Ok(name.to_string());
            }
            _ => {}
        }
    }
    Err("#[gnoblin::main] applies to a function: `fn main(g: &Gnoblin) { ... }`")
}

/// Reads the first parameter's `&Gnoblin` as `&'static Gnoblin`. A parameter that already names a lifetime, or is another type,
/// is left alone.
fn static_handle(item: TokenStream) -> TokenStream {
    let mut done = false;
    let mut after_fn = false;
    item.into_iter()
        .map(|token| match token {
            TokenTree::Ident(ident) if ident.to_string() == "fn" => {
                after_fn = true;
                TokenTree::Ident(ident)
            }
            TokenTree::Group(group) if after_fn && !done && group.delimiter() == Delimiter::Parenthesis => {
                done = true;
                TokenTree::Group(Group::new(Delimiter::Parenthesis, static_in_params(group.stream())))
            }
            other => other,
        })
        .collect()
}

/// `&Gnoblin` becomes `&'static Gnoblin` (also `&gnoblin::Gnoblin`) in the first parameter of `params`.
fn static_in_params(params: TokenStream) -> TokenStream {
    let tokens: Vec<TokenTree> = params.into_iter().collect();
    let mut out: Vec<TokenTree> = Vec::with_capacity(tokens.len() + 2);
    let mut index = 0;
    let mut done = false;
    while index < tokens.len() {
        out.push(tokens[index].clone());
        let is_ref = matches!(&tokens[index], TokenTree::Punct(punct) if punct.as_char() == '&');
        if is_ref && !done {
            // The type after `&`: a path of identifiers. A lifetime or `mut` ends the search.
            let mut end = index + 1;
            let mut last = None;
            while let Some(token) = tokens.get(end) {
                match token {
                    TokenTree::Ident(ident) if ident.to_string() != "mut" => last = Some(ident.to_string()),
                    TokenTree::Punct(punct) if punct.as_char() == ':' => {}
                    _ => break,
                }
                end += 1;
            }
            let is_lifetime = matches!(tokens.get(index + 1), Some(TokenTree::Punct(punct)) if punct.as_char() == '\'');
            if last.as_deref() == Some("Gnoblin") && !is_lifetime {
                let span = tokens[index].span();
                let mut tick = Punct::new('\'', Spacing::Joint);
                tick.set_span(span);
                out.push(TokenTree::Punct(tick));
                out.push(TokenTree::Ident(Ident::new("static", span)));
            }
            done = true;
        }
        index += 1;
    }
    out.into_iter().collect()
}

/// The source of the entry point for the function called `name`.
fn entry_source(name: &str) -> String {
    format!(
        r#"
#[doc(hidden)]
const _: () = {{
    fn __gnoblin_user(
        host: &'static ::gnoblin::host::Host,
    ) -> ::core::result::Result<(), ::std::string::String> {{
        let gnoblin = ::gnoblin::__private::root(host)?;
        ::gnoblin::__private::IntoInit::into_init({name}(gnoblin))
    }}

    static __GNOBLIN_ENTRY: ::gnoblin::__private::GnoblinPluginEntry =
        ::gnoblin::__private::entry(::gnoblin::__private::GnoblinStr::borrowed(env!("CARGO_PKG_NAME")));

    #[unsafe(no_mangle)]
    pub extern "C" fn gnoplugin_entry_v1() -> *const ::gnoblin::__private::GnoblinPluginEntry {{
        ::gnoblin::__private::set_user(__gnoblin_user);
        &__GNOBLIN_ENTRY
    }}
}};

::gnoblin::__program_main!({name});
"#
    )
}

/// A `compile_error!` that reports `message` at the attribute.
fn compile_error(message: &str) -> TokenStream {
    format!("::core::compile_error!({message:?});")
        .parse()
        .unwrap_or_default()
}
