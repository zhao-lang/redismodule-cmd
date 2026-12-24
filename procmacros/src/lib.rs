extern crate proc_macro;
use proc_macro::TokenStream;

use syn::parse::Parser;
use syn::{Error, Expr, Token, punctuated};

use std::fs::{OpenOptions, create_dir_all, remove_file};
use std::io::prelude::*;
use std::path::Path;

#[derive(Debug)]
struct Command {
    name: String,
    desc: String,
    args: Vec<Arg>,
}

// arg_type, data_type and kind are parsed but not yet rendered in the docs.
#[allow(dead_code)]
#[derive(Debug)]
struct Arg {
    name: String,
    desc: String,
    arg_type: String,
    data_type: String,
    kind: String,
    optional: bool,
}

#[proc_macro_attribute]
pub fn rediscmd_doc(attr: TokenStream, item: TokenStream) -> TokenStream {
    match generate_doc(&attr, item.clone()) {
        Ok(()) => item,
        Err(e) => {
            // report the error at the offending tokens, but keep the item so
            // that uses of it don't produce further errors
            let mut tokens = TokenStream::from(e.to_compile_error());
            tokens.extend(item);
            tokens
        }
    }
}

fn generate_doc(attr: &TokenStream, item: TokenStream) -> syn::Result<()> {
    let mut output = String::new();

    if let Some(body) = find_command(item.into()) {
        output = stringify_command(parse_command(body)?);
    }

    let filepath = Path::new("doc").join("COMMAND_REFERENCE_GEN.md");

    // delete file if first attr is passed
    if &attr.to_string() == "clean" {
        match remove_file(filepath.clone()) {
            Ok(_) => (),
            Err(e) => println!("Could not delete {:?}: {}", filepath.to_str(), e),
        }
    }

    // write out markdown
    create_dir_all("doc").unwrap();
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(filepath.to_str().unwrap())
        .unwrap();
    if let Err(e) = writeln!(file, "{}", output) {
        eprintln!("Couldn't write to file: {}", e);
    };

    Ok(())
}

/// Find the body of the first `command!{...}` invocation anywhere in `tokens`.
///
/// Searching recursively keeps this independent of how `thread_local!` (or any
/// other wrapper) expands the item the attribute is attached to.
fn find_command(tokens: proc_macro2::TokenStream) -> Option<proc_macro2::TokenStream> {
    use proc_macro2::TokenTree;

    let tts: Vec<TokenTree> = tokens.into_iter().collect();
    for (i, tt) in tts.iter().enumerate() {
        if let (TokenTree::Ident(id), Some(TokenTree::Punct(p)), Some(TokenTree::Group(g))) =
            (tt, tts.get(i + 1), tts.get(i + 2))
            && id == "command"
            && p.as_char() == '!'
        {
            return Some(g.stream());
        }
        if let TokenTree::Group(g) = tt
            && let Some(body) = find_command(g.stream())
        {
            return Some(body);
        }
    }
    None
}

fn parse_command(tokens: proc_macro2::TokenStream) -> syn::Result<Command> {
    let mut name = String::new();
    let mut desc = String::new();
    let mut args: Vec<Arg> = Vec::new();

    let mut pos: usize = 0;
    for tt in tokens.into_iter() {
        match tt {
            proc_macro2::TokenTree::Literal(l) => {
                if pos == 0 {
                    name = l.to_string();
                }
                if pos == 1 {
                    desc = l.to_string();
                }
                pos += 1
            }
            proc_macro2::TokenTree::Group(g) => {
                args = parse_args(g.stream())?;
            }
            _ => (),
        }
    }

    Ok(Command { name, desc, args })
}

fn parse_args(tokens: proc_macro2::TokenStream) -> syn::Result<Vec<Arg>> {
    let mut args: Vec<Arg> = Vec::new();

    for tt in tokens.into_iter() {
        if let proc_macro2::TokenTree::Group(g) = tt {
            args.push(parse_arg(g)?);
        }
    }

    Ok(args)
}

fn parse_arg(group: proc_macro2::Group) -> syn::Result<Arg> {
    let parser = punctuated::Punctuated::<Expr, Token![,]>::parse_terminated;
    let parsed = parser.parse2(group.stream())?;

    let mut cursor = parsed.iter();
    let mut next_field = |field: &str| {
        cursor
            .next()
            .ok_or_else(|| Error::new(group.span(), format!("argument is missing its {}", field)))
    };

    let name = parse_str(next_field("name")?, "name")?;
    let desc = parse_str(next_field("description")?, "description")?;
    let arg_type = parse_variant(next_field("argument type")?, "ArgType")?;
    let data_type = parse_data_type(next_field("data type")?)?;
    let kind = parse_variant(next_field("collection kind")?, "Collection")?;
    let optional = match next_field("default value")? {
        Expr::Path(p) => p
            .path
            .segments
            .first()
            .is_none_or(|seg| seg.ident != "None"),
        _ => true,
    };

    Ok(Arg {
        name,
        desc,
        arg_type,
        data_type,
        kind,
        optional,
    })
}

fn parse_str(expr: &Expr, field: &str) -> syn::Result<String> {
    if let Expr::Lit(l) = expr
        && let syn::Lit::Str(s) = &l.lit
    {
        return Ok(s.value());
    }

    Err(Error::new_spanned(
        expr,
        format!("argument {} must be a string literal", field),
    ))
}

// Parses `Enum::Variant`, optionally qualified (`some_crate::Enum::Variant`),
// and returns the variant's name.
fn parse_variant(expr: &Expr, enum_name: &str) -> syn::Result<String> {
    if let Expr::Path(p) = expr {
        let mut segs = p.path.segments.iter().rev();
        if let (Some(variant), Some(parent)) = (segs.next(), segs.next())
            && parent.ident == enum_name
        {
            return Ok(variant.ident.to_string());
        }
    }

    Err(Error::new_spanned(
        expr,
        format!(
            "expected a variant of `{0}`, written as `{0}::Variant`",
            enum_name
        ),
    ))
}

fn parse_data_type(expr: &Expr) -> syn::Result<String> {
    if let Expr::Path(p) = expr
        && let Some(seg) = p.path.segments.first()
    {
        return Ok(seg.ident.to_string());
    }

    Err(Error::new_spanned(
        expr,
        "argument data type must be a type name",
    ))
}

fn stringify_command(cmd: Command) -> String {
    let name = cmd.name.to_uppercase().replace("\"", "");
    let desc = cmd.desc.replace("\"", "");
    let args = stringify_args(cmd.args);

    let output = format!(
        "
### {name}
#### Format
```
placeholder
```
#### Description
{desc}
#### Example
```
placeholder
```
#### Parameters
{args}
",
        name = name,
        desc = desc,
        args = args
    );

    output
}

fn stringify_args(args: Vec<Arg>) -> String {
    let mut output = String::new();
    for arg in args {
        let name = arg.name.to_uppercase();
        let desc = arg.desc;
        let optional = if arg.optional { "Optional" } else { "Required" };

        let arg_out = format!(
            "
* **{name}**: {optional}. {desc}
",
            name = name,
            desc = desc,
            optional = optional
        );

        output.push_str(&arg_out);
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(src: &str) -> proc_macro2::TokenStream {
        src.parse().unwrap()
    }

    fn arg(name: &str, desc: &str, optional: bool) -> Arg {
        Arg {
            name: name.to_string(),
            desc: desc.to_string(),
            arg_type: "Arg".to_string(),
            data_type: "String".to_string(),
            kind: "Unit".to_string(),
            optional,
        }
    }

    #[test]
    fn parse_args_reads_every_field() {
        let args = parse_args(tokens(
            r#"["key", "the key", ArgType::Kwarg, u64, Collection::Vec, None]"#,
        ))
        .unwrap();

        assert_eq!(args.len(), 1);
        assert_eq!(args[0].name, "key");
        assert_eq!(args[0].desc, "the key");
        assert_eq!(args[0].arg_type, "Kwarg");
        assert_eq!(args[0].data_type, "u64");
        assert_eq!(args[0].kind, "Vec");
        assert!(!args[0].optional);
    }

    #[test]
    fn parse_args_with_default_is_optional() {
        let args = parse_args(tokens(
            r#"
            ["a", "", ArgType::Arg, u64, Collection::Unit, Some(1)],
            ["b", "", ArgType::Arg, u64, Collection::Unit, DEFAULT],
            "#,
        ))
        .unwrap();

        assert_eq!(args.len(), 2);
        assert!(args[0].optional);
        assert!(args[1].optional);
    }

    #[test]
    fn parse_args_preserves_order() {
        let args = parse_args(tokens(
            r#"
            ["first", "", ArgType::Arg, String, Collection::Unit, None],
            ["second", "", ArgType::Arg, String, Collection::Unit, None],
            "#,
        ))
        .unwrap();

        let names: Vec<&str> = args.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["first", "second"]);
    }

    #[test]
    fn parse_args_accepts_qualified_paths() {
        let args = parse_args(tokens(
            r#"["a", "", redismodule_cmd::ArgType::Kwarg, u64, redismodule_cmd::Collection::Vec, None]"#,
        )).unwrap();

        assert_eq!(args[0].arg_type, "Kwarg");
        assert_eq!(args[0].kind, "Vec");
    }

    #[test]
    fn parse_args_rejects_unrecognized_values() {
        let cases = [
            (
                r#"[1, "", ArgType::Arg, u64, Collection::Unit, None]"#,
                "argument name must be a string literal",
            ),
            (
                r#"["a", 2, ArgType::Arg, u64, Collection::Unit, None]"#,
                "argument description must be a string literal",
            ),
            (
                r#"["a", "", Other::Arg, u64, Collection::Unit, None]"#,
                "expected a variant of `ArgType`, written as `ArgType::Variant`",
            ),
            (
                r#"["a", "", ArgType, u64, Collection::Unit, None]"#,
                "expected a variant of `ArgType`, written as `ArgType::Variant`",
            ),
            (
                r#"["a", "", ArgType::Arg, 3, Collection::Unit, None]"#,
                "argument data type must be a type name",
            ),
            (
                r#"["a", "", ArgType::Arg, u64, Other::Vec, None]"#,
                "expected a variant of `Collection`, written as `Collection::Variant`",
            ),
        ];

        for (src, message) in cases.iter() {
            assert_eq!(
                parse_args(tokens(src)).unwrap_err().to_string(),
                *message,
                "{}",
                src
            );
        }
    }

    #[test]
    fn parse_args_empty() {
        assert!(parse_args(tokens("")).unwrap().is_empty());
    }

    #[test]
    fn parse_args_reports_the_missing_field() {
        let fields = [
            r#""a""#,
            r#""""#,
            "ArgType::Arg",
            "u64",
            "Collection::Unit",
            "None",
        ];
        let names = [
            "name",
            "description",
            "argument type",
            "data type",
            "collection kind",
            "default value",
        ];

        for (count, name) in names.iter().enumerate() {
            let src = format!("[{}]", fields[..count].join(", "));
            assert_eq!(
                parse_args(tokens(&src)).unwrap_err().to_string(),
                format!("argument is missing its {}", name)
            );
        }
    }

    #[test]
    fn parse_command_propagates_argument_errors() {
        let err = parse_command(tokens(
            r#"name: "test.set", desc: "sets a value", args: [["key"]]"#,
        ))
        .unwrap_err();

        assert_eq!(err.to_string(), "argument is missing its description");
    }

    #[test]
    fn parse_command_reads_name_desc_and_args() {
        let cmd = parse_command(tokens(
            r#"
            name: "test.set",
            desc: "sets a value",
            args: [
                ["key", "the key", ArgType::Arg, String, Collection::Unit, None],
                ["ttl", "expiry", ArgType::Kwarg, u64, Collection::Unit, Some(1)],
            ],
            "#,
        ))
        .unwrap();

        // Literals keep their quotes here; stringify_command strips them.
        assert_eq!(cmd.name, r#""test.set""#);
        assert_eq!(cmd.desc, r#""sets a value""#);
        assert_eq!(cmd.args.len(), 2);
        assert_eq!(cmd.args[0].name, "key");
        assert_eq!(cmd.args[1].name, "ttl");
    }

    #[test]
    fn parse_command_without_args() {
        let cmd = parse_command(tokens(r#"name: "test.ping", desc: "pings", args: []"#)).unwrap();

        assert_eq!(cmd.name, r#""test.ping""#);
        assert!(cmd.args.is_empty());
    }

    #[test]
    fn stringify_args_marks_required_and_optional() {
        let output = stringify_args(vec![
            arg("key", "the key", false),
            arg("ttl", "expiry", true),
        ]);

        assert_eq!(
            output,
            "\n* **KEY**: Required. the key\n\n* **TTL**: Optional. expiry\n"
        );
    }

    #[test]
    fn stringify_args_empty() {
        assert_eq!(stringify_args(vec![]), "");
    }

    #[test]
    fn stringify_command_renders_markdown() {
        let output = stringify_command(Command {
            name: r#""test.set""#.to_string(),
            desc: r#""sets a value""#.to_string(),
            args: vec![arg("key", "the key", false)],
        });

        let expected = "
### TEST.SET
#### Format
```
placeholder
```
#### Description
sets a value
#### Example
```
placeholder
```
#### Parameters

* **KEY**: Required. the key

";
        assert_eq!(output, expected);
    }

    #[test]
    fn find_command_searches_nested_groups() {
        let body = find_command(tokens(
            r#"const CMD: X = { fn init() -> Command { command!{ name: "a" } } };"#,
        ))
        .unwrap();

        assert_eq!(body.to_string(), tokens(r#"name: "a""#).to_string());
    }

    #[test]
    fn find_command_ignores_other_macros() {
        assert!(find_command(tokens("const X: u8 = other!{ 1 };")).is_none());
    }
}
