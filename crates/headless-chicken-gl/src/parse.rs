//! The syntax tree of a shader and the parser that builds it.
//!
//! The parser is recursive, so nesting is limited everywhere. Chains such as
//! `a + b + c` also count, because the tree they build is as deep.

use std::collections::HashSet;
use std::rc::Rc;

use crate::token::{Result, Source, Tok, Token, binary_level, fail};

/// Deepest tree of expressions or statements.
const MAX_DEPTH: u16 = 250;

pub(crate) type Name = Rc<str>;

/// Kind of number a value is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Base {
    Float,
    Int,
    Uint,
    Bool,
}

/// A type written in the source, before array sizes are known.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TypeName {
    Void,
    /// A scalar (one component) or vector.
    Vec(Base, u8),
    /// Columns and rows.
    Mat(u8, u8),
    Sampler2D,
    SamplerCube,
    Struct(Name),
}

/// A type with the size of an array, if it is one. The size is missing in
/// `float[](1.0, 2.0)`.
#[derive(Debug, Clone)]
pub(crate) struct TypeSpec {
    pub(crate) name: TypeName,
    pub(crate) array: Option<Option<Rc<Expr>>>,
}

#[derive(Debug)]
pub(crate) struct Expr {
    pub(crate) line: u32,
    depth: u16,
    /// Evaluating it may change a variable or take a long time, so it must
    /// not run where the source would not run it.
    pub(crate) effects: bool,
    pub(crate) kind: ExprKind,
}

type Sub = Box<Expr>;

#[derive(Debug)]
pub(crate) enum ExprKind {
    Int(i32),
    Uint(u32),
    Float(f32),
    Bool(bool),
    Var(Name),
    Binary(&'static str, Sub, Sub),
    Unary(&'static str, Sub),
    /// `=` with no operator, or `+=` and friends with one.
    Assign(Option<&'static str>, Sub, Sub),
    /// `++` and `--`; the first flag is set in front of the variable.
    Step {
        prefix: bool,
        up: bool,
        of: Sub,
    },
    Choose(Sub, Sub, Sub),
    Call(Name, Vec<Expr>),
    Construct(TypeSpec, Vec<Expr>),
    Index(Sub, Sub),
    Field(Sub, Name),
    /// `array.length()`
    Length(Sub),
    Comma(Sub, Sub),
}

/// One variable of a declaration.
#[derive(Debug)]
pub(crate) struct Declared {
    pub(crate) line: u32,
    pub(crate) name: Name,
    pub(crate) ty: TypeSpec,
    pub(crate) init: Option<Expr>,
}

#[derive(Debug)]
pub(crate) enum Stmt {
    Block(Vec<Stmt>),
    Declare {
        constant: bool,
        items: Vec<Declared>,
    },
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    /// `for` and `while`: start, condition, step, body.
    Loop(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Switch(Expr, Vec<Case>),
    Return(u32, Option<Expr>),
    Break(u32),
    Continue(u32),
    Discard(u32),
}

/// Labels of a `switch` (`None` is `default`) and the code after them.
#[derive(Debug)]
pub(crate) struct Case {
    pub(crate) labels: Vec<Option<Expr>>,
    pub(crate) body: Vec<Stmt>,
}

/// Where a global variable gets its value from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Storage {
    Plain,
    Const,
    Uniform,
    /// A vertex attribute.
    Attribute,
    /// Passed on by the vertex shader.
    VaryingOut,
    /// Received by the fragment shader.
    VaryingIn,
    /// A color the fragment shader produces.
    Color,
}

#[derive(Debug)]
pub(crate) struct Global {
    pub(crate) storage: Storage,
    pub(crate) flat: bool,
    pub(crate) location: Option<u32>,
    pub(crate) item: Declared,
}

/// How an argument is passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pass {
    In,
    Out,
    InOut,
}

#[derive(Debug)]
pub(crate) struct Param {
    pub(crate) pass: Pass,
    pub(crate) name: Name,
    pub(crate) ty: TypeSpec,
}

#[derive(Debug)]
pub(crate) struct Function {
    pub(crate) line: u32,
    pub(crate) name: Name,
    pub(crate) returns: TypeSpec,
    pub(crate) params: Vec<Param>,
    pub(crate) body: Vec<Stmt>,
    /// There is a `return` other than as the last statement.
    pub(crate) returns_early: bool,
}

#[derive(Debug)]
pub(crate) struct Struct {
    pub(crate) line: u32,
    pub(crate) name: Name,
    pub(crate) fields: Vec<(Name, TypeSpec)>,
}

/// A parsed shader.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    pub(crate) structs: Vec<Struct>,
    pub(crate) globals: Vec<Global>,
    pub(crate) functions: Vec<Rc<Function>>,
    /// Names of all variables that something assigns to.
    pub(crate) written: HashSet<Name>,
}

/// What stands in front of a declaration.
#[derive(Default)]
struct Qualifiers {
    storage: Option<&'static str>,
    constant: bool,
    flat: bool,
    location: Option<u32>,
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: u16,
    es3: bool,
    fragment: bool,
    structs: HashSet<Name>,
    /// Names of the functions seen so far.
    functions: HashSet<Name>,
    /// Functions that write to an argument, by name.
    writers: HashSet<Name>,
    returns: usize,
    tree: Tree,
}

/// Parses a preprocessed shader.
pub(crate) fn parse(source: Source, fragment: bool) -> Result<Tree> {
    let mut p = Parser {
        tokens: source.tokens,
        at: 0,
        depth: 0,
        es3: source.es3,
        fragment,
        structs: HashSet::new(),
        functions: HashSet::from(["modf".into()]),
        writers: HashSet::from(["modf".into()]),
        returns: 0,
        tree: Tree::default(),
    };
    while *p.peek() != Tok::End {
        p.global()?;
    }
    Ok(p.tree)
}

/// The variable at the bottom of `a.b[i].c`.
fn root(mut e: &Expr) -> Option<&Name> {
    loop {
        match &e.kind {
            ExprKind::Var(name) => return Some(name),
            ExprKind::Index(of, _) | ExprKind::Field(of, _) => e = of,
            _ => return None,
        }
    }
}

fn builtin_type(name: &str) -> Option<TypeName> {
    use Base::{Bool, Float, Int, Uint};
    Some(match name {
        "void" => TypeName::Void,
        "float" => TypeName::Vec(Float, 1),
        "int" => TypeName::Vec(Int, 1),
        "uint" => TypeName::Vec(Uint, 1),
        "bool" => TypeName::Vec(Bool, 1),
        "sampler2D" => TypeName::Sampler2D,
        "samplerCube" => TypeName::SamplerCube,
        _ => {
            let size = |c: u8| match c {
                b'2'..=b'4' => Some(c - b'0'),
                _ => None,
            };
            let (stem, digits) = name.split_at_checked(name.find(|c: char| c.is_ascii_digit())?)?;
            let digits = digits.as_bytes();
            match (stem, digits) {
                ("vec", [n]) => TypeName::Vec(Float, size(*n)?),
                ("ivec", [n]) => TypeName::Vec(Int, size(*n)?),
                ("uvec", [n]) => TypeName::Vec(Uint, size(*n)?),
                ("bvec", [n]) => TypeName::Vec(Bool, size(*n)?),
                ("mat", [n]) => TypeName::Mat(size(*n)?, size(*n)?),
                ("mat", [c, b'x', r]) => TypeName::Mat(size(*c)?, size(*r)?),
                _ => return None,
            }
        }
    })
}

fn is_unsupported_type(name: &str) -> bool {
    name.starts_with("sampler")
        || name.starts_with("isampler")
        || name.starts_with("usampler")
        || name.starts_with("image")
}

impl Parser {
    fn peek(&self) -> &Tok {
        self.tokens.get(self.at).map_or(&Tok::End, |t| &t.tok)
    }

    fn peek_at(&self, ahead: usize) -> &Tok {
        self.tokens
            .get(self.at + ahead)
            .map_or(&Tok::End, |t| &t.tok)
    }

    fn line(&self) -> u32 {
        self.tokens
            .get(self.at)
            .or(self.tokens.last())
            .map_or(0, |t| t.line)
    }

    fn next(&mut self) -> Tok {
        let tok = self.peek().clone();
        self.at += 1;
        tok
    }

    fn unexpected<T>(&self) -> Result<T> {
        fail(
            self.line(),
            format!("'{}' : syntax error", self.peek().show()),
        )
    }

    fn eat(&mut self, p: &str) -> bool {
        let found = matches!(self.peek(), Tok::P(q) if *q == p);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, p: &str) -> Result<()> {
        if self.eat(p) {
            Ok(())
        } else {
            self.unexpected()
        }
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Name(n) if &**n == word)
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        self.at += usize::from(found);
        found
    }

    fn name(&mut self) -> Result<Name> {
        match self.peek().clone() {
            Tok::Name(n) if builtin_type(&n).is_none() => {
                self.at += 1;
                Ok(n)
            }
            _ => self.unexpected(),
        }
    }

    /// Runs a part of the parser one level deeper.
    fn nested<T>(&mut self, part: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return fail(self.line(), "the code is nested too deeply");
        }
        self.depth += 1;
        let out = part(self);
        self.depth -= 1;
        out
    }

    fn expr_node(&self, line: u32, kind: ExprKind) -> Result<Expr> {
        let depth = match &kind {
            ExprKind::Binary(_, a, b)
            | ExprKind::Assign(_, a, b)
            | ExprKind::Index(a, b)
            | ExprKind::Comma(a, b) => a.depth.max(b.depth),
            ExprKind::Unary(_, a)
            | ExprKind::Step { of: a, .. }
            | ExprKind::Field(a, _)
            | ExprKind::Length(a) => a.depth,
            ExprKind::Choose(a, b, c) => a.depth.max(b.depth).max(c.depth),
            ExprKind::Call(_, args) | ExprKind::Construct(_, args) => {
                args.iter().map(|a| a.depth).max().unwrap_or(0)
            }
            _ => 0,
        } + 1;
        if depth > MAX_DEPTH {
            return fail(line, "the expression is nested too deeply");
        }
        let effects = match &kind {
            ExprKind::Assign(..) | ExprKind::Step { .. } => true,
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Comma(a, b) => {
                a.effects || b.effects
            }
            ExprKind::Unary(_, a) | ExprKind::Field(a, _) | ExprKind::Length(a) => a.effects,
            ExprKind::Choose(a, b, c) => a.effects || b.effects || c.effects,
            ExprKind::Call(name, args) => {
                self.functions.contains(name) || args.iter().any(|a| a.effects)
            }
            ExprKind::Construct(_, args) => args.iter().any(|a| a.effects),
            _ => false,
        };
        Ok(Expr {
            line,
            depth,
            effects,
            kind,
        })
    }

    // -------------------------------------------------------- expressions

    fn expression(&mut self) -> Result<Expr> {
        let mut left = self.assignment()?;
        while matches!(self.peek(), Tok::P(",")) {
            let line = self.line();
            self.at += 1;
            let right = self.assignment()?;
            left = self.expr_node(line, ExprKind::Comma(Box::new(left), Box::new(right)))?;
        }
        Ok(left)
    }

    fn assignment(&mut self) -> Result<Expr> {
        self.nested(Self::assignment_inner)
    }

    fn assignment_inner(&mut self) -> Result<Expr> {
        let left = self.binary(0)?;
        let line = self.line();
        if self.eat("?") {
            let yes = self.assignment()?;
            self.expect(":")?;
            let no = self.assignment()?;
            return self.expr_node(
                line,
                ExprKind::Choose(Box::new(left), Box::new(yes), Box::new(no)),
            );
        }
        let op = match self.peek() {
            Tok::P("=") => None,
            Tok::P("+=") => Some("+"),
            Tok::P("-=") => Some("-"),
            Tok::P("*=") => Some("*"),
            Tok::P("/=") => Some("/"),
            Tok::P("%=") => Some("%"),
            Tok::P("&=") => Some("&"),
            Tok::P("|=") => Some("|"),
            Tok::P("^=") => Some("^"),
            Tok::P("<<=") => Some("<<"),
            Tok::P(">>=") => Some(">>"),
            _ => return Ok(left),
        };
        self.at += 1;
        self.mark_written(&left);
        let right = self.assignment()?;
        self.expr_node(line, ExprKind::Assign(op, Box::new(left), Box::new(right)))
    }

    fn mark_written(&mut self, target: &Expr) {
        if let Some(name) = root(target) {
            self.tree.written.insert(Rc::clone(name));
        }
    }

    fn binary(&mut self, min: u8) -> Result<Expr> {
        let mut left = self.nested(Self::unary)?;
        loop {
            let Tok::P(op) = *self.peek() else {
                return Ok(left);
            };
            let Some(level) = binary_level(op).filter(|l| *l >= min) else {
                return Ok(left);
            };
            let line = self.line();
            self.at += 1;
            let right = self.nested(|p| p.binary(level + 1))?;
            left = self.expr_node(line, ExprKind::Binary(op, Box::new(left), Box::new(right)))?;
        }
    }

    fn unary(&mut self) -> Result<Expr> {
        let line = self.line();
        match *self.peek() {
            Tok::P(op @ ("-" | "+" | "!" | "~")) => {
                self.at += 1;
                let of = self.nested(Self::unary)?;
                self.expr_node(line, ExprKind::Unary(op, Box::new(of)))
            }
            Tok::P(op @ ("++" | "--")) => {
                self.at += 1;
                let of = self.nested(Self::unary)?;
                self.mark_written(&of);
                self.expr_node(
                    line,
                    ExprKind::Step {
                        prefix: true,
                        up: op == "++",
                        of: Box::new(of),
                    },
                )
            }
            _ => self.postfix(),
        }
    }

    fn arguments(&mut self) -> Result<Vec<Expr>> {
        self.expect("(")?;
        if self.is_word("void") && matches!(self.peek_at(1), Tok::P(")")) {
            self.at += 1;
        }
        let mut args = Vec::new();
        while !self.eat(")") {
            if !args.is_empty() {
                self.expect(",")?;
            }
            args.push(self.assignment()?);
        }
        Ok(args)
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        loop {
            let line = self.line();
            let kind = match self.peek() {
                Tok::P("[") => {
                    self.at += 1;
                    let index = self.nested(Self::expression)?;
                    self.expect("]")?;
                    ExprKind::Index(Box::new(e), Box::new(index))
                }
                Tok::P(".") => {
                    self.at += 1;
                    let name = self.name()?;
                    if &*name == "length" && self.eat("(") {
                        self.expect(")")?;
                        ExprKind::Length(Box::new(e))
                    } else {
                        ExprKind::Field(Box::new(e), name)
                    }
                }
                Tok::P(op @ ("++" | "--")) => {
                    let up = *op == "++";
                    self.at += 1;
                    self.mark_written(&e);
                    ExprKind::Step {
                        prefix: false,
                        up,
                        of: Box::new(e),
                    }
                }
                _ => return Ok(e),
            };
            e = self.expr_node(line, kind)?;
        }
    }

    fn primary(&mut self) -> Result<Expr> {
        let line = self.line();
        let kind = match self.next() {
            Tok::Int(v) => ExprKind::Int(v),
            Tok::Uint(v) => ExprKind::Uint(v),
            Tok::Float(v) => ExprKind::Float(v),
            Tok::P("(") => {
                let e = self.nested(Self::expression)?;
                self.expect(")")?;
                return Ok(e);
            }
            Tok::Name(name) => match &*name {
                "true" => ExprKind::Bool(true),
                "false" => ExprKind::Bool(false),
                _ if builtin_type(&name).is_some() || self.structs.contains(&name) => {
                    self.at -= 1;
                    let ty = self.type_spec()?;
                    let args = self.nested(Self::arguments)?;
                    ExprKind::Construct(ty, args)
                }
                _ if matches!(self.peek(), Tok::P("(")) => {
                    let args = self.nested(Self::arguments)?;
                    if self.writers.contains(&name) {
                        for arg in &args {
                            self.mark_written(arg);
                        }
                    }
                    ExprKind::Call(name, args)
                }
                _ => ExprKind::Var(name),
            },
            _ => {
                self.at -= 1;
                return self.unexpected();
            }
        };
        self.expr_node(line, kind)
    }

    // ------------------------------------------------------- declarations

    fn array_size(&mut self) -> Result<Option<Option<Rc<Expr>>>> {
        if !self.eat("[") {
            return Ok(None);
        }
        if self.eat("]") {
            return Ok(Some(None));
        }
        let size = self.nested(Self::expression)?;
        self.expect("]")?;
        if matches!(self.peek(), Tok::P("[")) {
            return fail(self.line(), "arrays of arrays are not supported");
        }
        Ok(Some(Some(Rc::new(size))))
    }

    fn type_spec(&mut self) -> Result<TypeSpec> {
        let line = self.line();
        let Tok::Name(name) = self.peek().clone() else {
            return self.unexpected();
        };
        let name = if let Some(ty) = builtin_type(&name) {
            ty
        } else if self.structs.contains(&name) {
            TypeName::Struct(name)
        } else if is_unsupported_type(&name) {
            return fail(line, format!("'{name}' : this type is not supported"));
        } else {
            return self.unexpected();
        };
        self.at += 1;
        let array = self.array_size()?;
        Ok(TypeSpec { name, array })
    }

    fn precision(&mut self) {
        while matches!(self.peek(), Tok::Name(n) if matches!(&**n, "lowp" | "mediump" | "highp")) {
            self.at += 1;
        }
    }

    fn qualifiers(&mut self) -> Result<Qualifiers> {
        let mut q = Qualifiers::default();
        loop {
            let Tok::Name(name) = self.peek().clone() else {
                return Ok(q);
            };
            let storage = match &*name {
                "const" => {
                    q.constant = true;
                    None
                }
                "flat" => {
                    q.flat = true;
                    None
                }
                "smooth" | "centroid" | "invariant" | "lowp" | "mediump" | "highp" => None,
                "layout" if matches!(self.peek_at(1), Tok::P("(")) => {
                    self.at += 2;
                    while !self.eat(")") {
                        let key = self.next();
                        if key == Tok::End {
                            return self.unexpected();
                        }
                        if self.eat("=") {
                            if let (Tok::Name(key), Tok::Int(v)) = (key, self.next()) {
                                if &*key == "location" {
                                    q.location = u32::try_from(v).ok();
                                }
                            }
                        }
                    }
                    continue;
                }
                "uniform" => Some("uniform"),
                "attribute" => Some("attribute"),
                "varying" => Some("varying"),
                "in" => Some("in"),
                "out" => Some("out"),
                "inout" => Some("inout"),
                _ => return Ok(q),
            };
            self.at += 1;
            if storage.is_some() {
                q.storage = storage;
            }
        }
    }

    fn struct_type(&mut self) -> Result<Name> {
        let line = self.line();
        self.at += 1; // struct
        let name = if matches!(self.peek(), Tok::P("{")) {
            // No source can name it, because of the space.
            format!("struct {}", self.structs.len()).into()
        } else {
            self.name()?
        };
        self.expect("{")?;
        let mut fields: Vec<(Name, TypeSpec)> = Vec::new();
        let mut seen = HashSet::new();
        while !self.eat("}") {
            self.precision();
            let ty = self.type_spec()?;
            loop {
                let name = self.name()?;
                let array = self.array_size()?.or(ty.array.clone());
                if !seen.insert(Rc::clone(&name)) {
                    return fail(line, format!("'{name}' : field defined twice"));
                }
                fields.push((
                    name,
                    TypeSpec {
                        name: ty.name.clone(),
                        array,
                    },
                ));
                if !self.eat(",") {
                    break;
                }
            }
            self.expect(";")?;
        }
        if !self.structs.insert(Rc::clone(&name)) {
            return fail(line, format!("'{name}' : redefinition"));
        }
        self.tree.structs.push(Struct {
            line,
            name: Rc::clone(&name),
            fields,
        });
        Ok(name)
    }

    /// The type of a declaration, which may define a struct on the way.
    fn declared_type(&mut self) -> Result<TypeSpec> {
        self.precision();
        if self.is_word("struct") {
            let name = TypeName::Struct(self.struct_type()?);
            let array = self.array_size()?;
            return Ok(TypeSpec { name, array });
        }
        self.type_spec()
    }

    /// `a, b[2], c = 1.0;` after the type.
    fn declared_items(&mut self, ty: &TypeSpec) -> Result<Vec<Declared>> {
        let mut items = Vec::new();
        if self.eat(";") {
            return Ok(items);
        }
        loop {
            let line = self.line();
            let name = self.name()?;
            let array = self.array_size()?.or(ty.array.clone());
            let init = if self.eat("=") {
                Some(self.assignment()?)
            } else {
                None
            };
            items.push(Declared {
                line,
                name,
                ty: TypeSpec {
                    name: ty.name.clone(),
                    array,
                },
                init,
            });
            if !self.eat(",") {
                self.expect(";")?;
                return Ok(items);
            }
        }
    }

    fn skip_precision_statement(&mut self) -> Result<bool> {
        if !self.eat_word("precision") {
            return Ok(false);
        }
        self.precision();
        self.at += 1; // the type; also ones that are not supported
        self.expect(";")?;
        Ok(true)
    }

    fn global(&mut self) -> Result<()> {
        if self.eat(";") || self.skip_precision_statement()? {
            return Ok(());
        }
        let line = self.line();
        let q = self.qualifiers()?;
        if self.is_word("invariant") || matches!(self.peek_at(1), Tok::P(";" | ",")) {
            // `invariant gl_Position;`
            while !self.eat(";") {
                if self.next() == Tok::End {
                    return self.unexpected();
                }
            }
            return Ok(());
        }
        if matches!(self.peek_at(1), Tok::P("{")) && !self.is_word("struct") {
            return fail(line, "interface blocks are not supported");
        }
        let ty = self.declared_type()?;
        if matches!(self.peek_at(1), Tok::P("(")) && matches!(self.peek(), Tok::Name(_)) {
            return self.function(line, ty);
        }
        let storage = match q.storage {
            None if q.constant => Storage::Const,
            None => Storage::Plain,
            Some("uniform") => Storage::Uniform,
            Some("attribute") if !self.fragment => Storage::Attribute,
            Some("varying") if self.fragment => Storage::VaryingIn,
            Some("varying") => Storage::VaryingOut,
            Some("in") if self.es3 && self.fragment => Storage::VaryingIn,
            Some("in") if self.es3 => Storage::Attribute,
            Some("out") if self.es3 && self.fragment => Storage::Color,
            Some("out") if self.es3 => Storage::VaryingOut,
            Some(other) => {
                return fail(line, format!("'{other}' : not allowed for this variable"));
            }
        };
        for item in self.declared_items(&ty)? {
            self.tree.globals.push(Global {
                storage,
                flat: q.flat,
                location: q.location,
                item,
            });
        }
        Ok(())
    }

    fn function(&mut self, line: u32, returns: TypeSpec) -> Result<()> {
        let name = self.name()?;
        self.expect("(")?;
        let mut params = Vec::new();
        if self.is_word("void") && matches!(self.peek_at(1), Tok::P(")")) {
            self.at += 1;
        }
        while !self.eat(")") {
            if !params.is_empty() {
                self.expect(",")?;
            }
            let q = self.qualifiers()?;
            let ty = self.declared_type()?;
            let name = if matches!(self.peek(), Tok::Name(_)) {
                self.name()?
            } else {
                "".into()
            };
            let array = self.array_size()?.or(ty.array.clone());
            let pass = match q.storage {
                Some("out") => Pass::Out,
                Some("inout") => Pass::InOut,
                _ => Pass::In,
            };
            params.push(Param {
                pass,
                name,
                ty: TypeSpec {
                    name: ty.name,
                    array,
                },
            });
        }
        self.functions.insert(Rc::clone(&name));
        if params.iter().any(|p| p.pass != Pass::In) {
            self.writers.insert(Rc::clone(&name));
        }
        if self.eat(";") {
            return Ok(()); // only announced
        }
        self.expect("{")?;
        self.returns = 0;
        let body = self.nested(Self::block)?;
        let last = usize::from(matches!(body.last(), Some(Stmt::Return(..))));
        self.tree.functions.push(Rc::new(Function {
            line,
            name,
            returns,
            params,
            body,
            returns_early: self.returns > last,
        }));
        Ok(())
    }

    // --------------------------------------------------------- statements

    /// Statements up to the closing brace.
    fn block(&mut self) -> Result<Vec<Stmt>> {
        let mut body = Vec::new();
        while !self.eat("}") {
            if *self.peek() == Tok::End {
                return self.unexpected();
            }
            body.push(self.statement()?);
        }
        Ok(body)
    }

    fn statement(&mut self) -> Result<Stmt> {
        self.nested(Self::statement_inner)
    }

    fn starts_declaration(&self) -> bool {
        let Tok::Name(name) = self.peek() else {
            return false;
        };
        if matches!(
            &**name,
            "const" | "lowp" | "mediump" | "highp" | "struct" | "invariant"
        ) {
            return true;
        }
        if builtin_type(name).is_none() && !self.structs.contains(name) {
            return is_unsupported_type(name) && matches!(self.peek_at(1), Tok::Name(_));
        }
        if matches!(self.peek_at(1), Tok::Name(_)) {
            return true;
        }
        // `float[2] a` against `float[2](1.0, 2.0)`: look past the brackets.
        if !matches!(self.peek_at(1), Tok::P("[")) {
            return false;
        }
        let mut open = 0usize;
        for ahead in 1..200 {
            match self.peek_at(ahead) {
                Tok::P("[") => open += 1,
                Tok::P("]") => {
                    open = open.saturating_sub(1);
                    if open == 0 {
                        return matches!(self.peek_at(ahead + 1), Tok::Name(_));
                    }
                }
                Tok::End => return false,
                _ => {}
            }
        }
        false
    }

    fn declaration(&mut self) -> Result<Stmt> {
        let q = self.qualifiers()?;
        let ty = self.declared_type()?;
        Ok(Stmt::Declare {
            constant: q.constant,
            items: self.declared_items(&ty)?,
        })
    }

    fn in_brackets(&mut self) -> Result<Expr> {
        self.expect("(")?;
        let e = self.expression()?;
        self.expect(")")?;
        Ok(e)
    }

    fn statement_inner(&mut self) -> Result<Stmt> {
        let line = self.line();
        if self.eat("{") {
            return Ok(Stmt::Block(self.block()?));
        }
        if self.eat(";") || self.skip_precision_statement()? {
            return Ok(Stmt::Block(Vec::new()));
        }
        if self.starts_declaration() {
            return self.declaration();
        }
        if self.eat_word("if") {
            let condition = self.in_brackets()?;
            let yes = Box::new(self.statement()?);
            let no = if self.eat_word("else") {
                Some(Box::new(self.statement()?))
            } else {
                None
            };
            return Ok(Stmt::If(condition, yes, no));
        }
        if self.eat_word("for") {
            self.expect("(")?;
            let start = if self.eat(";") {
                None
            } else if self.starts_declaration() {
                Some(Box::new(self.declaration()?))
            } else {
                let e = self.expression()?;
                self.expect(";")?;
                Some(Box::new(Stmt::Expr(e)))
            };
            let condition = if self.eat(";") {
                None
            } else {
                let e = self.expression()?;
                self.expect(";")?;
                Some(e)
            };
            let step = if self.eat(")") {
                None
            } else {
                let e = self.expression()?;
                self.expect(")")?;
                Some(e)
            };
            let body = Box::new(self.statement()?);
            return Ok(Stmt::Loop(start, condition, step, body));
        }
        if self.eat_word("while") {
            let condition = self.in_brackets()?;
            let body = Box::new(self.statement()?);
            return Ok(Stmt::Loop(None, Some(condition), None, body));
        }
        if self.eat_word("do") {
            let body = Box::new(self.statement()?);
            if !self.eat_word("while") {
                return self.unexpected();
            }
            let condition = self.in_brackets()?;
            self.expect(";")?;
            return Ok(Stmt::DoWhile(body, condition));
        }
        if self.es3 && self.eat_word("switch") {
            return self.switch();
        }
        if self.eat_word("return") {
            self.returns += 1;
            if self.eat(";") {
                return Ok(Stmt::Return(line, None));
            }
            let e = self.expression()?;
            self.expect(";")?;
            return Ok(Stmt::Return(line, Some(e)));
        }
        for (word, stmt) in [
            ("break", Stmt::Break(line)),
            ("continue", Stmt::Continue(line)),
            ("discard", Stmt::Discard(line)),
        ] {
            if self.eat_word(word) {
                self.expect(";")?;
                return Ok(stmt);
            }
        }
        let e = self.expression()?;
        self.expect(";")?;
        Ok(Stmt::Expr(e))
    }

    fn switch(&mut self) -> Result<Stmt> {
        let of = self.in_brackets()?;
        self.expect("{")?;
        let mut cases: Vec<Case> = Vec::new();
        while !self.eat("}") {
            let label = if self.eat_word("case") {
                Some(Some(self.expression()?))
            } else if self.eat_word("default") {
                Some(None)
            } else {
                None
            };
            match (label, cases.last_mut()) {
                (Some(label), last) => {
                    self.expect(":")?;
                    match last {
                        Some(case) if case.body.is_empty() => case.labels.push(label),
                        _ => cases.push(Case {
                            labels: vec![label],
                            body: Vec::new(),
                        }),
                    }
                }
                (None, None) => return self.unexpected(),
                (None, Some(_)) => {
                    let stmt = self.statement()?;
                    if let Some(case) = cases.last_mut() {
                        case.body.push(stmt);
                    }
                }
            }
        }
        Ok(Stmt::Switch(of, cases))
    }
}
