use std::{borrow::Cow, str};

use nom::{
    bytes::complete::{tag, take_while1},
    character::complete::char,
    combinator::{cut, eof, fail, opt, verify},
    error::context,
    multi::many1,
    sequence::{delimited, preceded},
    Finish, IResult, Parser,
};

use super::{context_error::CtxError, Descriptor, GlobalSymbol, Package, Scheme, Symbol};

/// Parses a symbol. With `LENIENT`, the parser also accepts what
/// [`parse_symbol`](crate::symbol::parse_symbol) accepts beyond the SCIP
/// grammar: schemes starting with "local", non-ASCII letters in unescaped
/// names, non-ASCII letters and numbers in local IDs, and escaped method
/// disambiguators.
pub(super) fn parse_symbol<const LENIENT: bool>(input: &str) -> Result<Symbol<'_>, String> {
    match parse_symbol_inner::<LENIENT>(input).finish() {
        Ok((_, symbol)) => Ok(symbol),
        Err(err) => Err(format!("Invalid symbol: '{input}'\n{err}",)),
    }
}

type PResult<'a, A> = IResult<&'a str, A, CtxError<&'a str>>;

fn parse_symbol_inner<const L: bool>(input: &str) -> PResult<'_, Symbol<'_>> {
    let (input, symbol) = if input.starts_with("local ") {
        parse_local_symbol::<L>(input)?
    } else {
        parse_global_symbol::<L>(input)?
    };
    eof.parse(input)?;
    Ok((input, symbol))
}

fn parse_local_symbol<const L: bool>(input: &str) -> PResult<'_, Symbol<'_>> {
    preceded(tag("local "), take_while1(is_local_id_char::<L>))
        .map(|local_id| Symbol::Local { local_id })
        .parse(input)
}

fn parse_global_symbol<const L: bool>(input: &str) -> PResult<'_, Symbol<'_>> {
    (
        parse_scheme::<L>,
        parse_package,
        many1(parse_descriptor::<L>),
    )
        .map(|(scheme, package, descriptors)| {
            Symbol::Global(GlobalSymbol {
                scheme,
                package,
                descriptors,
            })
        })
        .parse(input)
}

fn parse_scheme<const L: bool>(input: &str) -> PResult<'_, Scheme<'_>> {
    context(
        "Invalid scheme",
        verify(parse_space_terminated, |s: &Cow<'_, str>| {
            L || !s.starts_with("local")
        }),
    )
    .map(Scheme)
    .parse(input)
}

fn parse_package(input: &str) -> PResult<'_, Package<'_>> {
    (
        context("Invalid package manager", parse_space_terminated),
        context("Invalid package name", parse_space_terminated),
        context("Invalid package version", parse_space_terminated),
    )
        .map(|(manager, package_name, version)| Package {
            manager,
            package_name,
            version,
        })
        .parse(input)
}

fn parse_descriptor<const L: bool>(input: &str) -> PResult<'_, Descriptor<'_>> {
    match input.as_bytes().first() {
        Some(b'(') => parse_parameter_descriptor::<L>(input),
        Some(b'[') => parse_type_parameter_descriptor::<L>(input),
        _ => parse_named_descriptor::<L>(input),
    }
}

fn parse_type_parameter_descriptor<const L: bool>(input: &str) -> PResult<'_, Descriptor<'_>> {
    delimited(char('['), parse_name::<L>, char(']'))
        .map(Descriptor::TypeParameter)
        .parse(input)
}

fn parse_parameter_descriptor<const L: bool>(input: &str) -> PResult<'_, Descriptor<'_>> {
    delimited(char('('), parse_name::<L>, char(')'))
        .map(Descriptor::Parameter)
        .parse(input)
}

fn parse_named_descriptor<const L: bool>(input: &str) -> PResult<'_, Descriptor<'_>> {
    let (input, name) = parse_name::<L>(input)?;
    match input.chars().next() {
        Some('/') => Ok((&input[1..], Descriptor::Namespace(name))),
        Some('#') => Ok((&input[1..], Descriptor::Type(name))),
        Some('.') => Ok((&input[1..], Descriptor::Term(name))),
        Some(':') => Ok((&input[1..], Descriptor::Meta(name))),
        Some('!') => Ok((&input[1..], Descriptor::Macro(name))),
        Some('(') => {
            let (input, disambiguator) = if L {
                opt(parse_name::<L>).parse(&input[1..])?
            } else {
                opt(parse_simple_identifier::<L>).parse(&input[1..])?
            };
            let (input, _) = tag(").").parse(input)?;
            Ok((
                input,
                Descriptor::Method {
                    name,
                    disambiguator,
                },
            ))
        }
        _ => context("Missing descriptor suffix", cut(fail())).parse(input),
    }
}

fn parse_name<const L: bool>(input: &str) -> PResult<'_, Cow<'_, str>> {
    if input.starts_with('`') {
        parse_escaped_identifier(input)
    } else {
        parse_simple_identifier::<L>(input)
    }
}

/// The SCIP grammar's identifier characters. The formatter escapes every name
/// that contains anything else.
pub fn is_simple_identifier_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '+' || c == '-' || c == '$'
}

fn is_name_char<const L: bool>(c: char) -> bool {
    is_simple_identifier_char(c) || (L && !c.is_ascii() && c.is_alphabetic())
}

fn is_local_id_char<const L: bool>(c: char) -> bool {
    is_simple_identifier_char(c) || (L && !c.is_ascii() && c.is_alphanumeric())
}

fn parse_simple_identifier<const L: bool>(input: &str) -> PResult<'_, Cow<'_, str>> {
    take_while1(is_name_char::<L>)
        .map(Cow::Borrowed)
        .parse(input)
}

fn parse_escaped_identifier(input: &str) -> PResult<'_, Cow<'_, str>> {
    let (input, _) = char('`').parse(input)?;
    let (input, name) = parse_terminated(input, b'`')?;
    let (input, _) = char('`').parse(input)?;
    Ok((input, name))
}

fn parse_space_terminated(input: &str) -> PResult<'_, Cow<'_, str>> {
    let (input, terminated) = parse_terminated(input, b' ')?;
    let (input, _) = char(' ').parse(input)?;
    Ok((input, terminated))
}

fn parse_terminated(input: &str, terminator: u8) -> PResult<'_, Cow<'_, str>> {
    let mut needs_escape = false;
    let mut current = input;
    while let Some(offset) = current.bytes().position(|b| b == terminator) {
        let (_, rest) = current.split_at(offset + 1);
        if rest.starts_with(terminator as char) {
            needs_escape = true;
            current = &rest[1..];
        } else {
            let (raw, rest) = input.split_at(input.len() - rest.len() - 1);
            let escaped = if needs_escape {
                Cow::Owned(raw.replace(
                    str::from_utf8(&[terminator, terminator]).unwrap(),
                    str::from_utf8(&[terminator]).unwrap(),
                ))
            } else {
                Cow::Borrowed(raw)
            };
            return Ok((rest, escaped));
        }
    }
    context("Missing terminator", cut(fail())).parse(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_symbols() {
        assert_eq!(
            Symbol::parse("scip-java . . . Dude#lol!waow.")
                .unwrap()
                .to_string(),
            "scip-java . . . Dude#lol!waow."
        );
        assert_eq!(
            Symbol::parse("scip  java . . . Dude#lol!waow.")
                .unwrap()
                .to_string(),
            "scip  java . . . Dude#lol!waow."
        );
        assert_eq!(
            Symbol::parse("scip  java . . . `Dude```#`lol`!waow.")
                .unwrap()
                .to_string(),
            "scip  java . . . `Dude```#lol!waow."
        );
        assert_eq!(Symbol::parse("local 1").unwrap().to_string(), "local 1");
        assert_eq!(
            Symbol::parse("rust-analyzer cargo test_rust_dependency 0.1.0 println!")
                .unwrap()
                .to_string(),
            "rust-analyzer cargo test_rust_dependency 0.1.0 println!"
        );
        assert_eq!(
            Symbol::parse("s . . . ``.").unwrap().to_string(),
            "s . . . ``."
        );
        assert!(Symbol::parse_strict("local x . . . a.").is_err());
        // Accepted by `crate::symbol::parse_symbol`, but not by the SCIP
        // grammar.
        for (lenient, formatted) in [
            ("localx . . . a.", "localx . . . a."),
            ("s . . . 日本#", "s . . . `日本`#"),
            ("local é1", "local é1"),
            ("s . . . m(`a b`).", "s . . . m(`a b`)."),
        ] {
            assert!(Symbol::parse_strict(lenient).is_err(), "{lenient}");
            assert_eq!(Symbol::parse(lenient).unwrap().to_string(), formatted);
        }
        assert!(Symbol::parse("local x . . . a.").is_err());
        assert!(Symbol::parse("s . . . ²#").is_err());
        assert_eq!(
            Symbol::Global(GlobalSymbol {
                scheme: Default::default(),
                package: Default::default(),
                descriptors: vec![Descriptor::Type("hi".into())]
            })
            .to_string(),
            " . . . hi#"
        );
    }

    type Normalized = (String, String, String, String, Vec<(char, String, String)>);

    fn normalize(symbol: &Symbol) -> Normalized {
        match symbol {
            Symbol::Local { local_id } => (
                "local".into(),
                "".into(),
                "".into(),
                "".into(),
                vec![('L', local_id.to_string(), "".into())],
            ),
            Symbol::Global(global) => (
                global.scheme.as_str().into(),
                global.package.manager().unwrap_or("").into(),
                global.package.package_name().unwrap_or("").into(),
                global.package.version().unwrap_or("").into(),
                global
                    .descriptors
                    .iter()
                    .map(|descriptor| match descriptor {
                        Descriptor::Namespace(n) => ('/', n.to_string(), "".into()),
                        Descriptor::Type(n) => ('#', n.to_string(), "".into()),
                        Descriptor::Term(n) => ('.', n.to_string(), "".into()),
                        Descriptor::Meta(n) => (':', n.to_string(), "".into()),
                        Descriptor::Macro(n) => ('!', n.to_string(), "".into()),
                        Descriptor::Method {
                            name,
                            disambiguator,
                        } => (
                            'm',
                            name.to_string(),
                            disambiguator.as_deref().unwrap_or("").into(),
                        ),
                        Descriptor::TypeParameter(n) => ('[', n.to_string(), "".into()),
                        Descriptor::Parameter(n) => ('(', n.to_string(), "".into()),
                    })
                    .collect(),
            ),
        }
    }

    fn normalize_reference(symbol: &crate::types::Symbol) -> Normalized {
        use crate::types::descriptor::Suffix;
        let package = symbol.package.clone().unwrap_or_default();
        let descriptors = symbol
            .descriptors
            .iter()
            .map(|d| {
                let suffix = match d.suffix.enum_value().unwrap() {
                    Suffix::Package | Suffix::Namespace => '/',
                    Suffix::Type => '#',
                    Suffix::Term => '.',
                    Suffix::Meta => ':',
                    Suffix::Macro => '!',
                    Suffix::Method => 'm',
                    Suffix::TypeParameter => '[',
                    Suffix::Parameter => '(',
                    Suffix::Local => 'L',
                    Suffix::UnspecifiedSuffix => unreachable!(),
                };
                (suffix, d.name.clone(), d.disambiguator.clone())
            })
            .collect();
        (
            symbol.scheme.clone(),
            package.manager,
            package.name,
            package.version,
            descriptors,
        )
    }

    // Builds random symbols out of fragments that exercise every syntax rule,
    // and checks that `Symbol::parse` agrees with `crate::symbol::parse_symbol`
    // on each, and that formatting a parsed symbol round-trips.
    #[test]
    fn lenient_parsing_matches_reference_parser() {
        const PREFIXES: &[&str] = &[
            "",
            "local ",
            "s m p v ",
            "s . . . ",
            "local m p v ",
            "localx m p v ",
            "s  x m p v ",
            "s m p v",
        ];
        const FRAGMENTS: &[&str] = &[
            "local ", " ", "  ", "`", "``", ".", "#", "/", ":", "!", "(", ")", "[", "]", "().",
            "a", "Zz", "1", "_", "+", "-$", "=", "é", "²", "٣", "🧠", "Α", "日本", "\u{0301}",
            "(`", "`).", "`)", "a(", ").", "`a b`",
        ];
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let mut accepted = 0;
        for _ in 0..200_000 {
            let mut input = PREFIXES[next(PREFIXES.len())].to_string();
            for _ in 0..next(12) {
                input.push_str(FRAGMENTS[next(FRAGMENTS.len())]);
            }
            let reference = crate::symbol::parse_symbol(&input)
                .ok()
                .map(|s| normalize_reference(&s));
            let parsed = Symbol::parse(&input).ok();
            assert_eq!(parsed.as_ref().map(normalize), reference, "{input:?}");
            if let Some(parsed) = parsed {
                accepted += 1;
                let formatted = parsed.to_string();
                let reparsed = Symbol::parse(&formatted).unwrap();
                assert_eq!(normalize(&reparsed), normalize(&parsed), "{input:?}");
            }
        }
        // Guards against a generator that only produces invalid symbols.
        assert!(accepted > 1_000, "only {accepted} symbols parsed");
    }
}
