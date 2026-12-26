//! Splits shader source into tokens and runs the preprocessor.

use std::collections::HashMap;
use std::rc::Rc;

/// Longest source accepted, in bytes.
pub(crate) const MAX_SOURCE: usize = 1 << 20;
/// Most tokens accepted after macro expansion.
const MAX_TOKENS: usize = 300_000;
/// Most tokens a preprocessor may touch, including those thrown away.
const MAX_EXPANSIONS: usize = 1_000_000;
/// Longest name; the limit WebGL 1 sets.
const MAX_NAME: usize = 256;
/// Deepest nesting of `#if` and of macro arguments.
const MAX_DEPTH: usize = 64;

/// Why a shader does not compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompileError {
    pub(crate) line: u32,
    pub(crate) message: String,
}

pub(crate) type Result<T> = std::result::Result<T, CompileError>;

/// An error at a line.
pub(crate) fn fail<T>(line: u32, message: impl Into<String>) -> Result<T> {
    Err(CompileError {
        line,
        message: message.into(),
    })
}

/// What a token is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    Name(Rc<str>),
    Int(i32),
    Uint(u32),
    Float(f32),
    /// An operator or bracket.
    P(&'static str),
    End,
}

impl Tok {
    /// How the token looks in a message.
    pub(crate) fn show(&self) -> String {
        match self {
            Tok::Name(n) => n.to_string(),
            Tok::Int(v) => v.to_string(),
            Tok::Uint(v) => format!("{v}u"),
            Tok::Float(v) => format!("{v:?}"),
            Tok::P(p) => (*p).to_owned(),
            Tok::End => "end of source".to_owned(),
        }
    }
}

/// A token and the line it came from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub(crate) tok: Tok,
    pub(crate) line: u32,
}

/// Longest first, so that a prefix never wins.
const OPERATORS: &[&str] = &[
    "<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "<<", ">>", "+=", "-=",
    "*=", "/=", "%=", "&=", "|=", "^=", "(", ")", "[", "]", "{", "}", ".", ",", ";", ":", "?", "+",
    "-", "*", "/", "%", "<", ">", "=", "!", "~", "&", "|", "^", "#",
];

/// Replaces comments by a space and joins lines ending in a backslash,
/// keeping the count of lines right.
fn strip(source: &str) -> Vec<(u32, String)> {
    let mut lines = Vec::new();
    let mut now = String::new();
    let (mut line, mut start) = (1u32, 1u32);
    let mut chars = source.chars().peekable();
    let mut block = false;
    let mut comment = false;
    while let Some(c) = chars.next() {
        let c = if c == '\r' {
            if chars.peek() == Some(&'\n') {
                continue;
            }
            '\n'
        } else {
            c
        };
        if c == '\n' {
            line += 1;
            if block {
                if now.trim().is_empty() {
                    start = line;
                }
                continue;
            }
            comment = false;
            lines.push((start, std::mem::take(&mut now)));
            start = line;
        } else if block {
            if c == '*' && chars.peek() == Some(&'/') {
                chars.next();
                block = false;
            }
        } else if c == '\\' && matches!(chars.peek(), Some('\n' | '\r')) {
            if chars.next() == Some('\r') && chars.peek() == Some(&'\n') {
                chars.next();
            }
            line += 1;
        } else if comment {
            continue;
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            block = true;
            now.push(' ');
        } else if c == '/' && chars.peek() == Some(&'/') {
            comment = true;
        } else {
            now.push(c);
        }
    }
    lines.push((start, now));
    lines
}

fn number(text: &str, line: u32) -> Result<(Tok, usize)> {
    let bytes = text.as_bytes();
    let at = |i: usize| bytes.get(i).copied().unwrap_or(0);
    let bad = || fail(line, "invalid number");
    if at(0) == b'0' && matches!(at(1), b'x' | b'X') {
        let digits = bytes
            .iter()
            .skip(2)
            .take_while(|b| b.is_ascii_hexdigit())
            .count();
        let Ok(v) = u32::from_str_radix(text.get(2..2 + digits).unwrap_or(""), 16) else {
            return bad();
        };
        return Ok(if matches!(at(2 + digits), b'u' | b'U') {
            (Tok::Uint(v), 3 + digits)
        } else {
            (Tok::Int(v as i32), 2 + digits)
        });
    }
    let mut i = 0;
    let mut float = false;
    while at(i).is_ascii_digit() {
        i += 1;
    }
    if at(i) == b'.' {
        float = true;
        i += 1;
        while at(i).is_ascii_digit() {
            i += 1;
        }
    }
    if matches!(at(i), b'e' | b'E') {
        let sign = usize::from(matches!(at(i + 1), b'+' | b'-'));
        if at(i + 1 + sign).is_ascii_digit() {
            float = true;
            i += 1 + sign;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        }
    }
    let digits = text.get(..i).unwrap_or("");
    if float || matches!(at(i), b'f' | b'F') {
        let end = i + usize::from(matches!(at(i), b'f' | b'F'));
        return match digits.parse::<f32>() {
            Ok(v) => Ok((Tok::Float(v), end)),
            Err(_) => bad(),
        };
    }
    let octal = digits.len() > 1 && digits.starts_with('0');
    let Ok(v) = u32::from_str_radix(digits, if octal { 8 } else { 10 }) else {
        return bad();
    };
    Ok(if matches!(at(i), b'u' | b'U') {
        (Tok::Uint(v), i + 1)
    } else {
        (Tok::Int(v as i32), i)
    })
}

/// The tokens of one line. Text the language has no token for is an error.
fn tokens(text: &str, line: u32) -> Result<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let Some(first) = rest.chars().next() else {
            return Ok(out);
        };
        let second = rest.as_bytes().get(1).copied().unwrap_or(0);
        let (tok, used) = if first.is_ascii_alphabetic() || first == '_' {
            let used = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            if used > MAX_NAME {
                return fail(line, "identifier is too long");
            }
            (Tok::Name(rest.get(..used).unwrap_or("").into()), used)
        } else if first.is_ascii_digit() || (first == '.' && second.is_ascii_digit()) {
            number(rest, line)?
        } else if let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op)) {
            (Tok::P(op), op.len())
        } else {
            return fail(
                line,
                format!("'{}' : unexpected character", first.escape_default()),
            );
        };
        out.push(Token { tok, line });
        rest = rest.get(used..).unwrap_or("");
    }
}

#[derive(Debug, Clone)]
struct Macro {
    /// Parameter names, or `None` for a macro used without brackets.
    params: Option<Vec<Rc<str>>>,
    body: Rc<Vec<Token>>,
}

/// An `#if` that is still open.
struct Branch {
    /// This part is being read.
    on: bool,
    /// Some part was already read.
    done: bool,
    /// The code around it is being read.
    outer: bool,
    has_else: bool,
}

/// An item waiting to be expanded.
enum Item {
    Token(Token),
    /// The body of this macro ends here.
    EndOf(Rc<str>),
}

struct Preprocessor {
    macros: HashMap<Rc<str>, Macro>,
    /// Tokens touched so far.
    work: usize,
}

impl Preprocessor {
    fn count(&mut self, tokens: usize, line: u32) -> Result<()> {
        self.work = self.work.saturating_add(tokens);
        if self.work > MAX_EXPANSIONS {
            return fail(line, "macro expansion is too large");
        }
        Ok(())
    }

    fn define(&mut self, line: u32, rest: &str) -> Result<()> {
        let rest = rest.trim_start();
        let name_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let (name, after) = rest.split_at_checked(name_len).unwrap_or(("", ""));
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            return fail(line, "'#define' : a name is missing");
        }
        if name.len() > MAX_NAME {
            return fail(line, "identifier is too long");
        }
        if name.starts_with("GL_") || name == "defined" {
            return fail(line, format!("'{name}' : reserved macro name"));
        }
        let mut body = tokens(after, line)?;
        self.count(body.len() + 1, line)?;
        // Only a bracket directly after the name starts parameters.
        let params = if after.starts_with('(') {
            let Some(close) = body.iter().position(|t| t.tok == Tok::P(")")) else {
                return fail(line, "'#define' : missing ')'");
            };
            let mut names = Vec::new();
            for (i, token) in body.drain(..=close).enumerate().skip(1) {
                match token.tok {
                    Tok::Name(n) if i % 2 == 1 => names.push(n),
                    Tok::P(",") if i % 2 == 0 && i < close => {}
                    Tok::P(")") if i % 2 == 0 || i == 1 => {}
                    _ => return fail(line, "'#define' : invalid parameters"),
                }
            }
            Some(names)
        } else {
            None
        };
        let body = Rc::new(body);
        self.macros.insert(name.into(), Macro { params, body });
        Ok(())
    }

    /// Replaces macros. `defined` keeps its operand in an `#if` line.
    fn expand(&mut self, input: Vec<Token>, depth: usize, condition: bool) -> Result<Vec<Token>> {
        let mut out: Vec<Token> = Vec::with_capacity(input.len());
        let mut stack: Vec<Item> = input.into_iter().rev().map(Item::Token).collect();
        let mut active: Vec<Rc<str>> = Vec::new();
        while let Some(item) = stack.pop() {
            let token = match item {
                Item::Token(token) => token,
                Item::EndOf(name) => {
                    active.retain(|n| *n != name);
                    continue;
                }
            };
            self.count(1, token.line)?;
            let Tok::Name(name) = &token.tok else {
                out.push(token);
                continue;
            };
            let line = token.line;
            let is_operand = condition
                && (out.last().is_some_and(is_defined)
                    || (out.last().is_some_and(|t| t.tok == Tok::P("("))
                        && out.iter().nth_back(1).is_some_and(is_defined)));
            if is_operand || active.contains(name) {
                out.push(token);
                continue;
            }
            if &**name == "__LINE__" {
                out.push(Token {
                    tok: Tok::Int(line as i32),
                    line,
                });
                continue;
            }
            let Some(found) = self.macros.get(name).cloned() else {
                out.push(token);
                continue;
            };
            let name = Rc::clone(name);
            let mut args: Vec<Vec<Token>> = Vec::new();
            if let Some(params) = &found.params {
                // Without a bracket the name stands for itself.
                let next = stack.iter().rev().find_map(|i| match i {
                    Item::Token(t) => Some(t.tok == Tok::P("(")),
                    Item::EndOf(_) => None,
                });
                if next != Some(true) {
                    out.push(token);
                    continue;
                }
                let mut nesting = 0usize;
                let mut arg = Vec::new();
                loop {
                    let token = match stack.pop() {
                        Some(Item::Token(token)) => token,
                        Some(Item::EndOf(name)) => {
                            active.retain(|n| *n != name);
                            continue;
                        }
                        None => return fail(line, format!("'{name}' : unfinished macro call")),
                    };
                    self.count(1, line)?;
                    match token.tok {
                        Tok::P("(") => {
                            nesting += 1;
                            if nesting == 1 {
                                continue;
                            }
                        }
                        Tok::P(")") => {
                            nesting = nesting.saturating_sub(1);
                            if nesting == 0 {
                                break;
                            }
                        }
                        Tok::P(",") if nesting == 1 => {
                            args.push(std::mem::take(&mut arg));
                            continue;
                        }
                        _ => {}
                    }
                    arg.push(token);
                }
                if !(params.is_empty() && args.is_empty() && arg.is_empty()) {
                    args.push(arg);
                }
                if args.len() != params.len() {
                    return fail(line, format!("'{name}' : wrong number of macro arguments"));
                }
                if depth >= MAX_DEPTH {
                    return fail(line, "macro calls are nested too deeply");
                }
                for arg in &mut args {
                    *arg = self.expand(std::mem::take(arg), depth + 1, false)?;
                }
            }
            if active.len() >= 4 * MAX_DEPTH {
                return fail(line, "macros are nested too deeply");
            }
            active.push(Rc::clone(&name));
            stack.push(Item::EndOf(name));
            for token in found.body.iter().rev() {
                let param = match (&token.tok, &found.params) {
                    (Tok::Name(n), Some(params)) => params.iter().position(|p| p == n),
                    _ => None,
                };
                match param.and_then(|i| args.get(i)) {
                    Some(arg) => {
                        self.count(arg.len(), line)?;
                        stack.extend(arg.iter().rev().cloned().map(Item::Token));
                    }
                    None => stack.push(Item::Token(Token {
                        tok: token.tok.clone(),
                        line,
                    })),
                }
            }
        }
        Ok(out)
    }

    fn condition(&mut self, line: u32, rest: &str) -> Result<bool> {
        let input = tokens(rest, line)?;
        let expanded = self.expand(input, 0, true)?;
        let mut parser = Condition {
            tokens: &expanded,
            at: 0,
            line,
            macros: &self.macros,
        };
        let value = parser.binary(0, 0)?;
        if parser.at < expanded.len() {
            return fail(line, "'#if' : unexpected text after the condition");
        }
        Ok(value != 0)
    }
}

fn is_defined(token: &Token) -> bool {
    matches!(&token.tok, Tok::Name(n) if &**n == "defined")
}

/// Evaluates the expression of an `#if`.
struct Condition<'a> {
    tokens: &'a [Token],
    at: usize,
    line: u32,
    macros: &'a HashMap<Rc<str>, Macro>,
}

impl Condition<'_> {
    fn next(&mut self) -> Tok {
        let tok = self.tokens.get(self.at).map(|t| t.tok.clone());
        self.at += 1;
        tok.unwrap_or(Tok::End)
    }

    fn unary(&mut self, depth: usize) -> Result<i32> {
        if depth > MAX_DEPTH {
            return fail(self.line, "'#if' : nested too deeply");
        }
        match self.next() {
            Tok::Int(v) => Ok(v),
            Tok::Uint(v) => Ok(v as i32),
            Tok::P("!") => Ok(i32::from(self.unary(depth + 1)? == 0)),
            Tok::P("-") => Ok(self.unary(depth + 1)?.wrapping_neg()),
            Tok::P("+") => self.unary(depth + 1),
            Tok::P("~") => Ok(!self.unary(depth + 1)?),
            Tok::P("(") => {
                let v = self.binary(0, depth + 1)?;
                match self.next() {
                    Tok::P(")") => Ok(v),
                    _ => fail(self.line, "'#if' : missing ')'"),
                }
            }
            Tok::Name(n) if &*n == "defined" => {
                let mut tok = self.next();
                let bracket = tok == Tok::P("(");
                if bracket {
                    tok = self.next();
                }
                let Tok::Name(name) = tok else {
                    return fail(self.line, "'defined' : a name is missing");
                };
                if bracket && self.next() != Tok::P(")") {
                    return fail(self.line, "'defined' : missing ')'");
                }
                Ok(i32::from(self.macros.contains_key(&name)))
            }
            // A name that is no macro counts as 0.
            Tok::Name(_) => Ok(0),
            _ => fail(self.line, "'#if' : invalid condition"),
        }
    }

    fn binary(&mut self, min: u8, depth: usize) -> Result<i32> {
        let mut left = self.unary(depth)?;
        while let Some(Tok::P(op)) = self.tokens.get(self.at).map(|t| &t.tok) {
            let op = *op;
            let Some(level) = binary_level(op).filter(|l| *l >= min) else {
                break;
            };
            self.at += 1;
            let right = self.binary(level + 1, depth + 1)?;
            left = match op {
                "||" => i32::from(left != 0 || right != 0),
                "&&" => i32::from(left != 0 && right != 0),
                "|" => left | right,
                "^" => left ^ right,
                "&" => left & right,
                "==" => i32::from(left == right),
                "!=" => i32::from(left != right),
                "<" => i32::from(left < right),
                ">" => i32::from(left > right),
                "<=" => i32::from(left <= right),
                ">=" => i32::from(left >= right),
                "<<" => left.wrapping_shl(right as u32),
                ">>" => left.wrapping_shr(right as u32),
                "+" => left.wrapping_add(right),
                "-" => left.wrapping_sub(right),
                "*" => left.wrapping_mul(right),
                "/" | "%" if right == 0 => {
                    return fail(self.line, "'#if' : division by zero");
                }
                "/" => left.wrapping_div(right),
                "%" => left.wrapping_rem(right),
                _ => return fail(self.line, "'#if' : invalid operator"),
            };
        }
        Ok(left)
    }
}

/// How strongly an operator binds; higher is stronger.
pub(crate) fn binary_level(op: &str) -> Option<u8> {
    Some(match op {
        "||" => 0,
        "^^" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => return None,
    })
}

/// Preprocessed source.
pub(crate) struct Source {
    pub(crate) tokens: Vec<Token>,
    /// The source starts with `#version 300 es`.
    pub(crate) es3: bool,
}

/// Runs the preprocessor over a shader.
pub(crate) fn preprocess(source: &str) -> Result<Source> {
    if source.len() > MAX_SOURCE {
        return fail(0, "the source is too long");
    }
    let mut pp = Preprocessor {
        macros: HashMap::new(),
        work: 0,
    };
    let lines = strip(source);
    let es3 = lines
        .iter()
        .find(|(_, l)| !l.trim().is_empty())
        .is_some_and(|(_, l)| {
            let mut words = l.trim().trim_start_matches('#').split_whitespace();
            words.next() == Some("version") && words.next() == Some("300")
        });
    let known = [
        ("GL_ES", 1),
        ("__VERSION__", if es3 { 300 } else { 100 }),
        ("__FILE__", 0),
        ("GL_FRAGMENT_PRECISION_HIGH", 1),
        ("GL_OES_standard_derivatives", 1),
        ("GL_EXT_shader_texture_lod", 1),
        ("GL_EXT_frag_depth", 1),
    ];
    for (name, value) in known {
        let body = vec![Token {
            tok: Tok::Int(value),
            line: 0,
        }];
        pp.macros.insert(
            name.into(),
            Macro {
                params: None,
                body: Rc::new(body),
            },
        );
    }
    let mut out = Vec::new();
    // Lines of code are expanded together, so a macro call may span them.
    let mut run: Vec<Token> = Vec::new();
    let mut branches: Vec<Branch> = Vec::new();
    let mut last = 1;
    for (line, text) in lines {
        last = line;
        let on = branches.last().is_none_or(|b| b.on);
        let trimmed = text.trim();
        let Some(directive) = trimmed.strip_prefix('#') else {
            if on {
                let mut found = tokens(trimmed, line)?;
                run.append(&mut found);
                if run.len() > MAX_TOKENS {
                    return fail(line, "the shader has too many tokens");
                }
            }
            continue;
        };
        out.append(&mut pp.expand(std::mem::take(&mut run), 0, false)?);
        if out.len() > MAX_TOKENS {
            return fail(line, "the shader has too many tokens");
        }
        let directive = directive.trim_start();
        let split = directive
            .bytes()
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        let (name, rest) = directive.split_at_checked(split).unwrap_or(("", ""));
        match name {
            "if" | "ifdef" | "ifndef" => {
                if branches.len() >= MAX_DEPTH {
                    return fail(line, "'#if' : nested too deeply");
                }
                let holds = on
                    && match name {
                        "if" => pp.condition(line, rest)?,
                        _ => {
                            let word = rest.split_whitespace().next().unwrap_or("");
                            if word.is_empty() {
                                return fail(line, format!("'#{name}' : a name is missing"));
                            }
                            pp.macros.contains_key(word) == (name == "ifdef")
                        }
                    };
                branches.push(Branch {
                    on: holds,
                    done: holds,
                    outer: on,
                    has_else: false,
                });
            }
            "elif" | "else" => {
                let Some(mut branch) = branches.pop() else {
                    return fail(line, format!("'#{name}' : there is no '#if'"));
                };
                if branch.has_else {
                    return fail(line, format!("'#{name}' : after '#else'"));
                }
                let open = branch.outer && !branch.done;
                branch.on = open && (name == "else" || pp.condition(line, rest)?);
                branch.done |= branch.on;
                branch.has_else = name == "else";
                branches.push(branch);
            }
            "endif" => {
                if branches.pop().is_none() {
                    return fail(line, "'#endif' : there is no '#if'");
                }
            }
            _ if !on => {}
            "define" => pp.define(line, rest)?,
            "undef" => {
                pp.macros.remove(rest.trim());
            }
            "error" => return fail(line, format!("'#error' : {}", rest.trim())),
            "" | "version" | "extension" | "pragma" | "line" => {}
            _ => return fail(line, format!("'#{name}' : invalid directive")),
        }
    }
    if !branches.is_empty() {
        return fail(last, "'#if' : missing '#endif'");
    }
    out.append(&mut pp.expand(run, 0, false)?);
    if out.len() > MAX_TOKENS {
        return fail(last, "the shader has too many tokens");
    }
    out.push(Token {
        tok: Tok::End,
        line: last,
    });
    Ok(Source { tokens: out, es3 })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn text(source: &str) -> String {
        let out = preprocess(source).unwrap();
        let words: Vec<String> = out.tokens.iter().map(|t| t.tok.show()).collect();
        words[..words.len() - 1].join(" ")
    }

    #[test]
    fn expands_macros() {
        assert_eq!(text("#define A 1\nA B"), "1 B");
        assert_eq!(
            text("#define F(x, y) (x*y)\nF(a, F(b, c))"),
            "( a * ( b * c ) )"
        );
        assert_eq!(text("#define A B\n#define B A\nA"), "A");
        assert_eq!(text("#define F(x) x\nF\n(2) F"), "2 F");
        assert_eq!(text("#define N() 3\nN()"), "3");
        assert_eq!(text("#define A (1)\nA"), "( 1 )");
        assert_eq!(text("#define L a \\\n b\nL __LINE__"), "a b 3");
    }

    #[test]
    fn follows_conditions() {
        let source = "#define X 2\n#if X > 1 && defined(GL_ES)\na\n#elif 1\nb\n#else\nc\n#endif\n#ifndef X\nd\n#endif";
        assert_eq!(text(source), "a");
        assert_eq!(
            text("#if 0\n#error no\n#if 1\nx\n#endif\n#else\ny\n#endif"),
            "y"
        );
        assert_eq!(text("a /* x\n y */ b // c"), "a b");
    }

    #[test]
    fn reads_numbers() {
        assert_eq!(
            text("1. .5 1e3 0x1F 010 7u 2.5f"),
            "1.0 0.5 1000.0 31 8 7u 2.5"
        );
    }

    #[test]
    fn stops_explosions() {
        let mut source = String::from("#define A0 x x\n");
        for i in 1..60 {
            source += &format!("#define A{i} A{} A{}\n", i - 1, i - 1);
        }
        source += "A59";
        assert!(preprocess(&source).is_err());
        let nested = format!("#define F(x) x\n{}1{}", "F(".repeat(9000), ")".repeat(9000));
        assert!(preprocess(&nested).is_err());
    }
}
