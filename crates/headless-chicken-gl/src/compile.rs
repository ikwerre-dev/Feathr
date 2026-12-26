//! Turns the syntax tree of a shader into operations for the machine.
//!
//! Values are taken apart into single numbers, one register each, so that a
//! swizzle costs nothing and constant parts disappear while compiling.
//! Functions are inlined at every call. A variable is only written through
//! the mask of running lanes where the source could tell the difference:
//! when the write happens in another "region" (branch, loop body, function
//! that returns early) than the declaration.

mod builtins;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::consts as gl;
use crate::parse::{
    Base, Case, Declared, Expr, ExprKind, Function, Global, Name, Pass, Stmt, Storage, Tree,
    TypeName, TypeSpec,
};
use crate::token::{CompileError, Result, fail};
use crate::vm::{Bin, NONE, Op, R, Tri, Un};

/// Most operations of a compiled shader.
const MAX_OPS: usize = 300_000;
/// Most steps of compiling: expressions, statements and operations made,
/// counting every inlined call.
const MAX_WORK: usize = 3_000_000;
/// Registers for variables and values; constants are numbered from here on.
const CONSTANTS: usize = 0x8000;
/// Most registers a single variable may take.
const MAX_SLOTS: u32 = 16_384;
/// Deepest recursion while compiling, through expressions and calls.
const MAX_DEPTH: u32 = 1_200;
/// Uniform registers a stage may use: 1024 vectors.
const MAX_UNIFORM_SLOTS: u32 = 4096;
/// Varying registers a stage may use.
const MAX_VARYING_SLOTS: u32 = 64;

/// A type with all sizes known.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Ty {
    Void,
    Vec(Base, u8),
    Mat(u8, u8),
    Sampler2D,
    SamplerCube,
    Struct(Rc<StructTy>),
    Array(Rc<Ty>, u32),
}

#[derive(Debug)]
pub(crate) struct StructTy {
    name: Name,
    /// Name, type and first register of each field.
    fields: Vec<(Name, Ty, u32)>,
    slots: u32,
    depth: u32,
}

impl PartialEq for StructTy {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

const FLOAT: Ty = Ty::Vec(Base::Float, 1);
const INT: Ty = Ty::Vec(Base::Int, 1);
const UINT: Ty = Ty::Vec(Base::Uint, 1);
const BOOL: Ty = Ty::Vec(Base::Bool, 1);

impl Ty {
    /// Registers a value takes.
    pub(crate) fn slots(&self) -> u32 {
        match self {
            Ty::Void => 0,
            Ty::Vec(_, n) => u32::from(*n),
            Ty::Mat(c, r) => u32::from(*c) * u32::from(*r),
            Ty::Sampler2D | Ty::SamplerCube => 1,
            Ty::Struct(s) => s.slots,
            Ty::Array(of, n) => of.slots().saturating_mul(*n),
        }
    }

    fn show(&self) -> String {
        let vector = |stem: &str, one: &str, n: u8| match n {
            1 => one.to_owned(),
            n => format!("{stem}{n}"),
        };
        match self {
            Ty::Void => "void".into(),
            Ty::Vec(Base::Float, n) => vector("vec", "float", *n),
            Ty::Vec(Base::Int, n) => vector("ivec", "int", *n),
            Ty::Vec(Base::Uint, n) => vector("uvec", "uint", *n),
            Ty::Vec(Base::Bool, n) => vector("bvec", "bool", *n),
            Ty::Mat(c, r) if c == r => format!("mat{c}"),
            Ty::Mat(c, r) => format!("mat{c}x{r}"),
            Ty::Sampler2D => "sampler2D".into(),
            Ty::SamplerCube => "samplerCube".into(),
            Ty::Struct(s) => s.name.to_string(),
            Ty::Array(of, n) => format!("{}[{n}]", of.show()),
        }
    }

    /// The kind of number, for scalars and vectors.
    fn base(&self) -> Option<Base> {
        match self {
            Ty::Vec(b, _) => Some(*b),
            Ty::Mat(..) => Some(Base::Float),
            _ => None,
        }
    }

    /// The constant WebGL uses for this type.
    pub(crate) fn gl_type(&self) -> u32 {
        match self {
            Ty::Vec(base, n) => {
                let (one, two) = match base {
                    Base::Float => (gl::FLOAT, gl::FLOAT_VEC2),
                    Base::Int => (gl::INT, gl::INT_VEC2),
                    Base::Uint => (gl::UNSIGNED_INT, gl::UNSIGNED_INT_VEC2),
                    Base::Bool => (gl::BOOL, gl::BOOL_VEC2),
                };
                if *n == 1 {
                    one
                } else {
                    two + u32::from(*n) - 2
                }
            }
            Ty::Mat(c, r) => match (c, r) {
                (2, 2) => gl::FLOAT_MAT2,
                (3, 3) => gl::FLOAT_MAT3,
                (4, 4) => gl::FLOAT_MAT4,
                (2, 3) => gl::FLOAT_MAT2X3,
                (2, 4) => gl::FLOAT_MAT2X4,
                (3, 2) => gl::FLOAT_MAT3X2,
                (3, 4) => gl::FLOAT_MAT3X4,
                (4, 2) => gl::FLOAT_MAT4X2,
                _ => gl::FLOAT_MAT4X3,
            },
            Ty::Sampler2D => gl::SAMPLER_2D,
            Ty::SamplerCube => gl::SAMPLER_CUBE,
            _ => 0,
        }
    }

    /// Adds the kind of each register to a list.
    fn bases(&self, out: &mut Vec<Base>) {
        match self {
            Ty::Void => {}
            Ty::Vec(b, n) => out.extend(std::iter::repeat_n(*b, usize::from(*n))),
            Ty::Mat(..) => {
                out.extend(std::iter::repeat_n(Base::Float, self.slots() as usize));
            }
            Ty::Sampler2D | Ty::SamplerCube => out.push(Base::Int),
            Ty::Struct(s) => s.fields.iter().for_each(|(_, ty, _)| ty.bases(out)),
            Ty::Array(of, n) => (0..*n).for_each(|_| of.bases(out)),
        }
    }
}

/// A variable the outside can see.
#[derive(Debug, Clone)]
pub(crate) struct Port {
    pub(crate) name: String,
    /// Type as a WebGL constant; of one element if it is an array.
    pub(crate) kind: u32,
    /// Registers of one element.
    pub(crate) slots: u32,
    /// Elements, 1 if it is no array.
    pub(crate) count: u32,
    pub(crate) array: bool,
    pub(crate) reg: R,
    pub(crate) location: Option<u32>,
    pub(crate) flat: bool,
    /// The code refers to it.
    pub(crate) used: bool,
}

/// Registers with a fixed meaning.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Fixed {
    pub(crate) position: R,
    pub(crate) point_size: R,
    pub(crate) vertex_id: R,
    pub(crate) instance_id: R,
    pub(crate) frag_coord: R,
    pub(crate) front_facing: R,
    pub(crate) point_coord: R,
    /// First of the four registers of the fragment color.
    pub(crate) color: R,
    /// Registers `color` really has; the rest count as 0, 0, 1.
    pub(crate) color_slots: u32,
    pub(crate) depth: Option<R>,
    pub(crate) reads_point_coord: bool,
}

/// A compiled shader.
#[derive(Debug, Clone)]
pub(crate) struct Module {
    pub(crate) code: Vec<Op>,
    /// Constants fill the registers from `first_constant` on.
    pub(crate) constants: Vec<u32>,
    pub(crate) first_constant: usize,
    /// Registers to clear before every run: first and count.
    pub(crate) cleared: Vec<(R, u32)>,
    pub(crate) uniforms: Vec<Port>,
    pub(crate) attributes: Vec<Port>,
    pub(crate) varyings: Vec<Port>,
    pub(crate) fixed: Fixed,
    pub(crate) es3: bool,
    /// Cost of one run without loops.
    pub(crate) cost: u64,
}

impl Module {
    /// Registers a machine needs.
    pub(crate) fn registers(&self) -> usize {
        self.first_constant + self.constants.len()
    }

    /// Bytes of memory in use.
    pub(crate) fn bytes(&self) -> usize {
        self.code.len() * size_of::<Op>() + self.constants.len() * 4 + 1024
    }
}

/// The registers of a value: a range, or a short list in any order.
#[derive(Debug, Clone, Copy)]
enum Regs {
    Range(R, u32),
    List([R; 16], u8),
}

impl Regs {
    fn len(&self) -> u32 {
        match self {
            Regs::Range(_, n) => *n,
            Regs::List(_, n) => u32::from(*n),
        }
    }

    fn get(&self, i: u32) -> R {
        match self {
            Regs::Range(first, n) if i < *n => first.saturating_add(i as u16),
            Regs::List(list, n) if i < u32::from(*n) => {
                list.get(i as usize).copied().unwrap_or(NONE)
            }
            _ => NONE,
        }
    }

    fn iter(&self) -> impl Iterator<Item = R> + '_ {
        (0..self.len()).map(|i| self.get(i))
    }

    /// `len` registers from `start` on.
    fn part(&self, start: u32, len: u32) -> Self {
        match self {
            Regs::Range(first, _) => Regs::Range(first.saturating_add(start as u16), len),
            Regs::List(..) => {
                let mut list = [NONE; 16];
                for (i, r) in (0..len).zip(list.iter_mut()) {
                    *r = self.get(start + i);
                }
                Regs::List(list, len as u8)
            }
        }
    }
}

/// A computed value.
#[derive(Debug, Clone)]
struct Val {
    ty: Ty,
    regs: Regs,
}

/// Something that can be read and perhaps assigned to.
#[derive(Debug, Clone)]
struct Place {
    ty: Ty,
    regs: Regs,
    /// Register with a distance to add to every register, for an index only
    /// known when the shader runs.
    offset: Option<R>,
    /// Region of the variable, if it can be assigned to.
    region: Option<u32>,
}

/// What a register is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// An intermediate value, read by the expression around it only.
    Temp,
    /// A variable that never changes after it was set.
    Fixed,
    /// A variable that may change.
    Variable,
}

/// What to note when a variable is mentioned.
#[derive(Debug, Clone, Copy)]
enum Mark {
    Nothing,
    Uniform(usize, usize),
    Attribute(usize),
    Varying(usize),
    Color(usize),
    FragColor,
    FragDepth,
    PointCoord,
}

#[derive(Debug, Clone)]
struct Var {
    ty: Ty,
    regs: Regs,
    /// See [`Place::region`].
    region: Option<u32>,
    mark: Mark,
}

/// A function being inlined.
struct Frame {
    returns: Ty,
    result: Regs,
    /// Region of the caller, which reads the result.
    region: u32,
    early: bool,
    slot: u8,
    first_scope: usize,
    /// Position of the function in the list.
    id: usize,
}

struct LoopFrame {
    slot: u8,
    is_switch: bool,
}

struct Signature {
    function: Rc<Function>,
    params: Vec<Ty>,
    returns: Ty,
}

struct Compiler<'t> {
    tree: &'t Tree,
    fragment: bool,
    es3: bool,
    code: Vec<Op>,
    constants: Vec<u32>,
    constant_index: HashMap<u32, R>,
    /// Next free register and the most ever used.
    next: usize,
    most: usize,
    uses: Vec<Use>,
    structs: HashMap<Name, Rc<StructTy>>,
    signatures: Vec<Signature>,
    by_name: HashMap<Name, Vec<usize>>,
    compiled: HashSet<usize>,
    /// The first scope holds the global variables.
    scopes: Vec<HashMap<Name, Var>>,
    frames: Vec<Frame>,
    loops: Vec<LoopFrame>,
    /// Jumps to the end of each open construct, still without a target.
    exits: Vec<Vec<usize>>,
    region: u32,
    last_region: u32,
    /// Mask slots in use.
    slots: u8,
    /// Times lanes were removed so far.
    kills: u32,
    depth: u32,
    work: usize,
    line: u32,
    cleared: Vec<(R, u32)>,
    uniforms: Vec<Port>,
    attributes: Vec<Port>,
    varyings: Vec<Port>,
    colors: Vec<Port>,
    fixed: Fixed,
    frag_color: bool,
    frag_depth: R,
}

/// Compiles a parsed shader.
pub(crate) fn compile(tree: &Tree, fragment: bool, es3: bool) -> Result<Module> {
    let mut c = Compiler {
        tree,
        fragment,
        es3,
        code: Vec::new(),
        constants: Vec::new(),
        constant_index: HashMap::new(),
        next: 0,
        most: 0,
        uses: Vec::new(),
        structs: HashMap::new(),
        signatures: Vec::new(),
        by_name: HashMap::new(),
        compiled: HashSet::new(),
        scopes: vec![HashMap::new()],
        frames: Vec::new(),
        loops: Vec::new(),
        exits: vec![Vec::new()],
        region: 1,
        last_region: 1,
        slots: 0,
        kills: 0,
        depth: 0,
        work: 0,
        line: 0,
        cleared: Vec::new(),
        uniforms: Vec::new(),
        attributes: Vec::new(),
        varyings: Vec::new(),
        colors: Vec::new(),
        fixed: Fixed::default(),
        frag_color: false,
        frag_depth: 0,
    };
    c.fixed_variables()?;
    for global in &tree.globals {
        c.global(global)?;
    }
    c.functions()?;
    c.finish()
}

impl Compiler<'_> {
    fn fail<T>(&self, message: impl Into<String>) -> Result<T> {
        fail(self.line, message)
    }

    /// Counts work and depth around a recursive step.
    fn deeper<T>(&mut self, part: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.work += 1;
        if self.work > MAX_WORK {
            return self.fail("the shader is too complex");
        }
        if self.depth >= MAX_DEPTH {
            return self.fail("the code is nested too deeply");
        }
        self.depth += 1;
        let out = part(self);
        self.depth -= 1;
        out
    }

    // ----------------------------------------------------------- registers

    fn alloc(&mut self, n: u32, usage: Use) -> Result<R> {
        let first = self.next;
        let end = first + n as usize;
        if n > MAX_SLOTS || end > CONSTANTS {
            return self.fail("the shader needs too many registers");
        }
        self.next = end;
        self.most = self.most.max(end);
        self.uses.resize(self.most, Use::Temp);
        if let Some(uses) = self.uses.get_mut(first..end) {
            uses.fill(usage);
        }
        Ok(first as R)
    }

    fn usage(&self, r: R) -> Use {
        self.uses.get(usize::from(r)).copied().unwrap_or(Use::Fixed)
    }

    fn constant(&mut self, bits: u32) -> Result<R> {
        if let Some(r) = self.constant_index.get(&bits) {
            return Ok(*r);
        }
        let r = CONSTANTS + self.constants.len();
        if r >= usize::from(NONE) {
            return self.fail("the shader has too many constants");
        }
        self.constants.push(bits);
        self.constant_index.insert(bits, r as R);
        Ok(r as R)
    }

    fn float(&mut self, v: f32) -> Result<R> {
        self.constant(v.to_bits())
    }

    /// The value of a register that holds a constant.
    fn known(&self, r: R) -> Option<u32> {
        self.constants
            .get(usize::from(r).checked_sub(CONSTANTS)?)
            .copied()
    }

    fn emit(&mut self, op: Op) -> Result<usize> {
        self.work += 1;
        if self.code.len() >= MAX_OPS || self.work > MAX_WORK {
            return self.fail("the shader is too complex");
        }
        self.code.push(op);
        Ok(self.code.len() - 1)
    }

    fn un(&mut self, op: Un, x: R) -> Result<R> {
        if let Some(x) = self.known(x) {
            return self.constant(op.scalar(x, 0, 0));
        }
        let d = self.alloc(1, Use::Temp)?;
        self.emit(Op::Un(op, d, x))?;
        Ok(d)
    }

    fn bin(&mut self, op: Bin, x: R, y: R) -> Result<R> {
        if let (Some(x), Some(y)) = (self.known(x), self.known(y)) {
            return self.constant(op.scalar(x, y, 0));
        }
        let d = self.alloc(1, Use::Temp)?;
        self.emit(Op::Bin(op, d, x, y))?;
        Ok(d)
    }

    fn tri(&mut self, op: Tri, x: R, y: R, z: R) -> Result<R> {
        if let (Some(x), Some(y), Some(z)) = (self.known(x), self.known(y), self.known(z)) {
            return self.constant(op.scalar(x, y, z));
        }
        let d = self.alloc(1, Use::Temp)?;
        self.emit(Op::Tri(op, d, x, y, z))?;
        Ok(d)
    }

    /// A value from its registers.
    fn gather(&mut self, ty: Ty, regs: &[R]) -> Result<Val> {
        let regs = if regs.len() <= 16 {
            let mut list = [NONE; 16];
            for (to, from) in list.iter_mut().zip(regs) {
                *to = *from;
            }
            Regs::List(list, regs.len() as u8)
        } else {
            let first = self.alloc(regs.len() as u32, Use::Temp)?;
            for (i, r) in regs.iter().enumerate() {
                self.emit(Op::Mov(first + i as R, *r))?;
            }
            Regs::Range(first, regs.len() as u32)
        };
        Ok(Val { ty, regs })
    }

    fn single(&self, ty: Ty, r: R) -> Val {
        Val {
            ty,
            regs: Regs::Range(r, 1),
        }
    }

    /// First register of the value, copied if its registers are scattered.
    fn contiguous(&mut self, regs: Regs) -> Result<R> {
        let first = regs.get(0);
        if regs
            .iter()
            .enumerate()
            .all(|(i, r)| usize::from(r) == usize::from(first) + i)
        {
            return Ok(first);
        }
        self.copy(regs, Use::Temp)
    }

    fn copy(&mut self, regs: Regs, usage: Use) -> Result<R> {
        let to = self.alloc(regs.len(), usage)?;
        for (i, r) in regs.iter().enumerate() {
            self.emit(Op::Mov(to + i as R, r))?;
        }
        Ok(to)
    }

    /// The value in registers that a later assignment cannot change.
    fn snapshot(&mut self, v: Val) -> Result<Val> {
        if v.regs.iter().all(|r| self.usage(r) != Use::Variable) {
            return Ok(v);
        }
        let first = self.copy(v.regs, Use::Temp)?;
        Ok(Val {
            regs: Regs::Range(first, v.regs.len()),
            ty: v.ty,
        })
    }

    // -------------------------------------------------------------- places

    fn load(&mut self, place: &Place) -> Result<Val> {
        let Some(off) = place.offset else {
            return Ok(Val {
                ty: place.ty.clone(),
                regs: place.regs,
            });
        };
        let n = place.regs.len();
        let first = self.alloc(n, Use::Temp)?;
        for (i, base) in place.regs.iter().enumerate() {
            self.emit(Op::Load {
                d: first + i as R,
                base,
                off,
            })?;
        }
        Ok(Val {
            ty: place.ty.clone(),
            regs: Regs::Range(first, n),
        })
    }

    /// Lets the last operations write their results straight to a variable
    /// instead of to intermediate registers.
    fn retarget(&mut self, to: Regs, from: Regs) -> bool {
        let n = from.len() as usize;
        let Some(start) = self.code.len().checked_sub(n) else {
            return false;
        };
        if n > 16 || from.iter().any(|r| self.usage(r) != Use::Temp) {
            return false;
        }
        let Some(tail) = self.code.get_mut(start..) else {
            return false;
        };
        for (i, op) in tail.iter_mut().enumerate() {
            if op.plain_dst().copied() != Some(from.get(i as u32)) {
                return false;
            }
            for earlier in 0..i as u32 {
                if op.may_read(from.get(earlier)) || op.may_read(to.get(earlier)) {
                    return false;
                }
            }
        }
        // A list may name a register twice.
        for i in 0..from.len() {
            for j in 0..i {
                if from.get(i) == from.get(j) {
                    return false;
                }
            }
        }
        for (i, op) in tail.iter_mut().enumerate() {
            if let Some(d) = op.plain_dst() {
                *d = to.get(i as u32);
            }
        }
        true
    }

    /// Assigns a value of the right type to a place.
    fn store(&mut self, place: &Place, value: &Val) -> Result<()> {
        let (to, mut from) = (place.regs, value.regs);
        let masked = place.region != Some(self.region);
        if let Some(off) = place.offset {
            if from.len() > 1 {
                from = self.snapshot(value.clone())?.regs;
            }
            for (base, s) in to.iter().zip(from.iter()) {
                self.emit(Op::Store { base, off, s })?;
            }
            return Ok(());
        }
        if !masked && self.retarget(to, from) {
            return Ok(());
        }
        // `v.xy = v.yx` must not read what it has just written.
        let clashes =
            to.len() <= 16 && (0..from.len()).any(|i| (0..i).any(|j| to.get(j) == from.get(i)));
        if clashes {
            from = Regs::Range(self.copy(from, Use::Temp)?, from.len());
        }
        for (d, s) in to.iter().zip(from.iter()) {
            if d != s {
                self.emit(if masked {
                    Op::MovMasked(d, s)
                } else {
                    Op::Mov(d, s)
                })?;
            }
        }
        Ok(())
    }

    fn lookup(&mut self, name: &Name) -> Result<Place> {
        let first = self.frames.last().map_or(1, |f| f.first_scope);
        let local = self.scopes.get(first..).unwrap_or_default();
        let found = local
            .iter()
            .rev()
            .find_map(|s| s.get(name))
            .or_else(|| self.scopes.first().and_then(|s| s.get(name)));
        let Some(var) = found.cloned() else {
            if let Some(v) = limit_constant(name) {
                let r = self.constant(v)?;
                return Ok(Place {
                    ty: INT,
                    regs: Regs::Range(r, 1),
                    offset: None,
                    region: None,
                });
            }
            return self.fail(format!("'{name}' : undeclared identifier"));
        };
        let touch = |ports: &mut Vec<Port>, from: usize, to: usize| {
            for port in ports.get_mut(from..to).unwrap_or_default() {
                port.used = true;
            }
        };
        match var.mark {
            Mark::Nothing => {}
            Mark::Uniform(from, to) => touch(&mut self.uniforms, from, to),
            Mark::Attribute(i) => touch(&mut self.attributes, i, i + 1),
            Mark::Varying(i) => touch(&mut self.varyings, i, i + 1),
            Mark::Color(i) => touch(&mut self.colors, i, i + 1),
            Mark::FragColor => self.frag_color = true,
            Mark::FragDepth => self.fixed.depth = Some(self.frag_depth),
            Mark::PointCoord => self.fixed.reads_point_coord = true,
        }
        Ok(Place {
            ty: var.ty,
            regs: var.regs,
            offset: None,
            region: var.region,
        })
    }

    /// The place an expression names; a computed value counts as a place
    /// that cannot be assigned to.
    fn place(&mut self, e: &Expr) -> Result<Place> {
        self.deeper(|c| {
            c.line = e.line;
            match &e.kind {
                ExprKind::Var(name) => c.lookup(name),
                ExprKind::Index(of, index) => {
                    let of = c.place(of)?;
                    let index = c.eval(index)?;
                    c.line = e.line;
                    c.indexed(of, &index)
                }
                ExprKind::Field(of, field) => {
                    let of = c.place(of)?;
                    c.line = e.line;
                    c.field(of, field)
                }
                _ => {
                    let v = c.eval(e)?;
                    Ok(Place {
                        ty: v.ty,
                        regs: v.regs,
                        offset: None,
                        region: None,
                    })
                }
            }
        })
    }

    fn indexed(&mut self, of: Place, index: &Val) -> Result<Place> {
        if index.ty != INT && index.ty != UINT {
            return self.fail("'[]' : the index is not an integer");
        }
        let (ty, count) = match &of.ty {
            Ty::Array(ty, n) => ((**ty).clone(), *n),
            Ty::Mat(c, r) => (Ty::Vec(Base::Float, *r), u32::from(*c)),
            Ty::Vec(base, n) if *n > 1 => (Ty::Vec(*base, 1), u32::from(*n)),
            ty => {
                return self.fail(format!("'[]' : '{}' cannot be indexed", ty.show()));
            }
        };
        let stride = ty.slots();
        let r = index.regs.get(0);
        if let Some(i) = self.known(r) {
            if i >= count {
                return self.fail(format!("'[]' : index {} out of range", i as i32));
            }
            return Ok(Place {
                ty,
                regs: of.regs.part(i * stride, stride),
                ..of
            });
        }
        let mut regs = of.regs;
        if matches!(regs, Regs::List(..)) {
            if of.offset.is_some() || of.region.is_some() {
                return self.fail("'[]' : a swizzle can only be indexed with a constant");
            }
            regs = Regs::Range(self.contiguous(regs)?, regs.len());
        }
        let d = self.alloc(1, Use::Temp)?;
        self.emit(Op::Index {
            d,
            i: r,
            count: count as u16,
            stride: stride as u16,
        })?;
        let offset = match of.offset {
            Some(outer) => self.bin(Bin::IAdd, outer, d)?,
            None => d,
        };
        Ok(Place {
            ty,
            regs: regs.part(0, stride),
            offset: Some(offset),
            region: of.region,
        })
    }

    fn field(&mut self, of: Place, field: &Name) -> Result<Place> {
        match &of.ty {
            Ty::Struct(s) => {
                let Some((_, ty, at)) = s.fields.iter().find(|(name, ..)| name == field) else {
                    return self.fail(format!("'{field}' : no such field in structure"));
                };
                Ok(Place {
                    ty: ty.clone(),
                    regs: of.regs.part(*at, ty.slots()),
                    offset: of.offset,
                    region: of.region,
                })
            }
            Ty::Vec(base, n) => {
                let sets = ["xyzw", "rgba", "stpq"];
                let mut list = [NONE; 16];
                let len = field.len();
                let set = sets
                    .iter()
                    .find(|set| field.chars().all(|c| set.contains(c)));
                let Some(set) = set.filter(|_| (1..=4).contains(&len)) else {
                    return self.fail(format!("'{field}' : illegal vector field selection"));
                };
                let mut region = of.region;
                for (i, c) in field.chars().enumerate() {
                    let at = set.find(c).unwrap_or(0) as u32;
                    if at >= u32::from(*n) {
                        return self.fail(format!("'{field}' : vector field out of range"));
                    }
                    let r = of.regs.get(at);
                    if list.contains(&r) {
                        region = None; // cannot assign to `v.xx`
                    }
                    if let Some(to) = list.get_mut(i) {
                        *to = r;
                    }
                }
                Ok(Place {
                    ty: Ty::Vec(*base, len as u8),
                    regs: Regs::List(list, len as u8),
                    offset: of.offset,
                    region,
                })
            }
            ty => self.fail(format!("'{field}' : '{}' has no fields", ty.show())),
        }
    }

    // --------------------------------------------------------- expressions

    /// Evaluates expressions in order; results stay valid when a later one
    /// changes a variable.
    fn eval_all(&mut self, list: &[Expr]) -> Result<Vec<Val>> {
        let mut out = Vec::with_capacity(list.len());
        for (i, e) in list.iter().enumerate() {
            let mut v = self.eval(e)?;
            if list.iter().skip(i + 1).any(|e| e.effects) {
                v = self.snapshot(v)?;
            }
            out.push(v);
        }
        Ok(out)
    }

    /// Evaluates an expression whose value nobody needs.
    fn eval_unused(&mut self, e: &Expr) -> Result<()> {
        if let ExprKind::Step { up, of, .. } = &e.kind {
            self.line = e.line;
            self.step(true, *up, of)?;
        } else {
            self.eval(e)?;
        }
        Ok(())
    }

    fn eval(&mut self, e: &Expr) -> Result<Val> {
        self.deeper(|c| {
            c.line = e.line;
            c.eval_inner(e)
        })
    }

    fn eval_bool(&mut self, e: &Expr) -> Result<R> {
        let v = self.eval(e)?;
        if v.ty != BOOL {
            self.line = e.line;
            return self.fail("boolean expression expected");
        }
        Ok(v.regs.get(0))
    }

    fn eval_inner(&mut self, e: &Expr) -> Result<Val> {
        Ok(match &e.kind {
            ExprKind::Int(v) => {
                let r = self.constant(*v as u32)?;
                self.single(INT, r)
            }
            ExprKind::Uint(v) => {
                let r = self.constant(*v)?;
                self.single(UINT, r)
            }
            ExprKind::Float(v) => {
                let r = self.float(*v)?;
                self.single(FLOAT, r)
            }
            ExprKind::Bool(v) => {
                let r = self.constant(if *v { u32::MAX } else { 0 })?;
                self.single(BOOL, r)
            }
            ExprKind::Var(_) | ExprKind::Index(..) | ExprKind::Field(..) => {
                let place = self.place(e)?;
                self.load(&place)?
            }
            ExprKind::Binary(op @ ("&&" | "||"), a, b) => {
                let left = self.eval_bool(a)?;
                let and = *op == "&&";
                if !b.effects {
                    let right = self.eval_bool(b)?;
                    let r = self.bin(if and { Bin::And } else { Bin::Or }, left, right)?;
                    return Ok(self.single(BOOL, r));
                }
                let result = self.alloc(1, Use::Variable)?;
                self.emit(Op::Mov(result, left))?;
                let test = if and { left } else { self.un(Un::Not, left)? };
                let place = Place {
                    ty: BOOL,
                    regs: Regs::Range(result, 1),
                    offset: None,
                    region: Some(self.region),
                };
                self.branch(
                    test,
                    |c| {
                        let r = c.eval_bool(b)?;
                        let v = c.single(BOOL, r);
                        c.store(&place, &v)
                    },
                    None::<fn(&mut Self) -> Result<()>>,
                )?;
                self.single(BOOL, result)
            }
            ExprKind::Binary(op, a, b) => {
                let mut left = self.eval(a)?;
                if b.effects {
                    left = self.snapshot(left)?;
                }
                let right = self.eval(b)?;
                self.line = e.line;
                self.binary(op, &left, &right)?
            }
            ExprKind::Unary(op, a) => {
                let v = self.eval(a)?;
                self.line = e.line;
                let kind = match (*op, v.ty.base()) {
                    ("+", Some(Base::Float | Base::Int | Base::Uint)) => return Ok(v),
                    ("-", Some(Base::Float)) => Un::FNeg,
                    ("-", Some(Base::Int | Base::Uint)) => Un::INeg,
                    ("!", _) if v.ty == BOOL => Un::Not,
                    ("~", Some(Base::Int | Base::Uint)) => Un::Not,
                    _ => {
                        return self.fail(format!("'{op}' : wrong operand type '{}'", v.ty.show()));
                    }
                };
                self.each(kind, &v)?
            }
            ExprKind::Assign(op, to, value) => {
                let place = self.place(to)?;
                let mut v = self.eval(value)?;
                self.line = e.line;
                if let Some(op) = op {
                    let old = self.load(&place)?;
                    v = self.binary(op, &old, &v)?;
                }
                self.assign(&place, v)?
            }
            ExprKind::Step { prefix, up, of } => self.step(*prefix, *up, of)?,
            ExprKind::Choose(test, yes, no) => self.choose(e.line, test, yes, no)?,
            ExprKind::Call(name, args) => self.call(e.line, name, args)?,
            ExprKind::Construct(ty, args) => {
                let args = self.eval_all(args)?;
                self.line = e.line;
                self.construct(ty, &args)?
            }
            ExprKind::Length(of) => {
                let of = self.place(of)?;
                let Ty::Array(_, n) = of.ty else {
                    return self.fail("'length' : not an array");
                };
                let r = self.constant(n)?;
                self.single(INT, r)
            }
            ExprKind::Comma(a, b) => {
                self.eval_unused(a)?;
                self.eval(b)?
            }
        })
    }

    fn assign(&mut self, place: &Place, v: Val) -> Result<Val> {
        if place.region.is_none() {
            return self.fail("'assign' : l-value required (this cannot be assigned to)");
        }
        if place.ty != v.ty {
            return self.fail(format!(
                "'assign' : cannot convert from '{}' to '{}'",
                v.ty.show(),
                place.ty.show()
            ));
        }
        self.store(place, &v)?;
        // The value itself may have been computed straight into the variable.
        Ok(if place.offset.is_none() {
            Val {
                ty: v.ty,
                regs: place.regs,
            }
        } else {
            v
        })
    }

    fn step(&mut self, prefix: bool, up: bool, of: &Expr) -> Result<Val> {
        let place = self.place(of)?;
        let mut old = self.load(&place)?;
        if !prefix {
            old = self.snapshot(old)?;
        }
        let one = match old.ty.base() {
            Some(Base::Float) => 1f32.to_bits(),
            Some(Base::Int | Base::Uint) => 1,
            _ => return self.fail("'++' : wrong operand type"),
        };
        let ty = Ty::Vec(old.ty.base().unwrap_or(Base::Float), 1);
        let one = self.constant(one)?;
        let one = self.single(ty, one);
        let new = self.binary(if up { "+" } else { "-" }, &old, &one)?;
        let new = self.assign(&place, new)?;
        Ok(if prefix { new } else { old })
    }

    fn choose(&mut self, line: u32, test: &Expr, yes: &Expr, no: &Expr) -> Result<Val> {
        let test = self.eval_bool(test)?;
        if let Some(v) = self.known(test) {
            return self.eval(if v != 0 { yes } else { no });
        }
        if !yes.effects && !no.effects {
            let (a, b) = (self.eval(yes)?, self.eval(no)?);
            self.line = line;
            self.same_type(&a.ty, &b.ty)?;
            let mut regs = Vec::new();
            for (x, y) in a.regs.iter().zip(b.regs.iter()) {
                regs.push(self.tri(Tri::Select, test, x, y)?);
            }
            return self.gather(a.ty, &regs);
        }
        // Only one side may run. The type is known after the first one, so
        // the result gets the registers behind the values of that side.
        let test = self.snapshot(Val {
            ty: BOOL,
            regs: Regs::Range(test, 1),
        })?;
        let mut result: Option<Place> = None;
        let region = self.region;
        let not = self.un(Un::Not, test.regs.get(0))?;
        for (test, side) in [(test.regs.get(0), yes), (not, no)] {
            let result = &mut result;
            self.branch(
                test,
                |c| {
                    let v = c.eval(side)?;
                    let place = match result {
                        Some(place) => {
                            c.line = line;
                            c.same_type(&place.ty, &v.ty)?;
                            place.clone()
                        }
                        None => {
                            let n = v.ty.slots();
                            let first = c.alloc(n, Use::Variable)?;
                            result
                                .insert(Place {
                                    ty: v.ty.clone(),
                                    regs: Regs::Range(first, n),
                                    offset: None,
                                    region: Some(region),
                                })
                                .clone()
                        }
                    };
                    c.store(&place, &v)
                },
                None::<fn(&mut Self) -> Result<()>>,
            )?;
        }
        match result {
            Some(place) => self.load(&place),
            None => self.fail("'?:' : no value"),
        }
    }

    fn same_type(&self, a: &Ty, b: &Ty) -> Result<()> {
        if a == b {
            return Ok(());
        }
        self.fail(format!(
            "'?:' : no operation exists for '{}' and '{}'",
            a.show(),
            b.show()
        ))
    }

    fn each(&mut self, op: Un, v: &Val) -> Result<Val> {
        let mut regs = Vec::new();
        for r in v.regs.iter() {
            regs.push(self.un(op, r)?);
        }
        self.gather(v.ty.clone(), &regs)
    }

    /// Applies an operation to matching components; a scalar matches all.
    fn pairs(&mut self, op: Bin, a: &Val, b: &Val, ty: Ty) -> Result<Val> {
        let n = a.regs.len().max(b.regs.len());
        let mut regs = Vec::new();
        for i in 0..n {
            let x = a.regs.get(if a.regs.len() == 1 { 0 } else { i });
            let y = b.regs.get(if b.regs.len() == 1 { 0 } else { i });
            regs.push(self.bin(op, x, y)?);
        }
        self.gather(ty, &regs)
    }

    fn binary(&mut self, op: &str, a: &Val, b: &Val) -> Result<Val> {
        if matches!(op, "==" | "!=") && a.ty == b.ty && a.ty != Ty::Void {
            let r = self.equal(a, b)?;
            let r = if op == "==" { r } else { self.un(Un::Not, r)? };
            return Ok(self.single(BOOL, r));
        }
        if op == "*" {
            if let Some(v) = self.matrix_product(a, b)? {
                return Ok(v);
            }
        }
        let wrong = |c: &Self| {
            c.fail(format!(
                "'{op}' : wrong operand types - no operation '{op}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}'",
                a.ty.show(),
                b.ty.show()
            ))
        };
        let (Some(left), Some(right)) = (a.ty.base(), b.ty.base()) else {
            return wrong(self);
        };
        let shift = matches!(op, "<<" | ">>");
        let ints = |b: Base| matches!(b, Base::Int | Base::Uint);
        if left != right && !(shift && ints(left) && ints(right)) {
            return wrong(self);
        }
        let ty = if a.ty == b.ty || b.regs.len() == 1 || shift {
            a.ty.clone()
        } else if a.regs.len() == 1 {
            b.ty.clone()
        } else {
            return wrong(self);
        };
        if shift && b.regs.len() != 1 && b.regs.len() != a.regs.len() {
            return wrong(self);
        }
        let scalar = a.regs.len() == 1 && b.regs.len() == 1;
        use Base::{Bool, Float, Int, Uint};
        let kind = match (op, left) {
            ("+", Float) => Bin::FAdd,
            ("-", Float) => Bin::FSub,
            ("*", Float) => Bin::FMul,
            ("/", Float) => Bin::FDiv,
            ("+", Int | Uint) => Bin::IAdd,
            ("-", Int | Uint) => Bin::ISub,
            ("*", Int | Uint) => Bin::IMul,
            ("/", Int) => Bin::IDiv,
            ("/", Uint) => Bin::UDiv,
            ("%", Int) => Bin::IRem,
            ("%", Uint) => Bin::URem,
            ("&", Int | Uint) => Bin::And,
            ("|", Int | Uint) => Bin::Or,
            ("^", Int | Uint) => Bin::Xor,
            ("<<", Int | Uint) => Bin::Shl,
            (">>", Int) => Bin::IShr,
            (">>", Uint) => Bin::UShr,
            ("^^", Bool) if scalar => Bin::Xor,
            ("<" | ">" | "<=" | ">=", Float | Int | Uint) if scalar => {
                let (less, or_equal) = compare_ops(left);
                let strict = op.len() == 1;
                let kind = if strict { less } else { or_equal };
                return if op.starts_with('<') {
                    self.pairs(kind, a, b, BOOL)
                } else {
                    self.pairs(kind, b, a, BOOL)
                };
            }
            _ => return wrong(self),
        };
        self.pairs(kind, a, b, ty)
    }

    fn equal(&mut self, a: &Val, b: &Val) -> Result<R> {
        let mut bases = Vec::new();
        a.ty.bases(&mut bases);
        let mut all = self.constant(u32::MAX)?;
        for ((x, y), base) in a.regs.iter().zip(b.regs.iter()).zip(bases) {
            let kind = if base == Base::Float {
                Bin::FEq
            } else {
                Bin::IEq
            };
            let same = self.bin(kind, x, y)?;
            all = if self.known(all) == Some(u32::MAX) {
                same
            } else {
                self.bin(Bin::And, all, same)?
            };
        }
        Ok(all)
    }

    /// Sum of products of two lists of registers.
    fn dot(&mut self, pairs: impl IntoIterator<Item = (R, R)>) -> Result<R> {
        let mut sum = None;
        for (x, y) in pairs {
            sum = Some(match sum {
                None => self.bin(Bin::FMul, x, y)?,
                Some(sum) => self.tri(Tri::Mad, x, y, sum)?,
            });
        }
        match sum {
            Some(r) => Ok(r),
            None => self.float(0.0),
        }
    }

    /// `a * b` where at least one is a matrix and the other no scalar.
    fn matrix_product(&mut self, a: &Val, b: &Val) -> Result<Option<Val>> {
        // As columns, rows of the left and right side.
        let (ac, ar, bc, br) = match (&a.ty, &b.ty) {
            (Ty::Mat(ac, ar), Ty::Mat(bc, br)) => (*ac, *ar, *bc, *br),
            (Ty::Mat(ac, ar), Ty::Vec(Base::Float, n)) if *n > 1 => (*ac, *ar, 1, *n),
            (Ty::Vec(Base::Float, n), Ty::Mat(bc, br)) if *n > 1 => (*n, 1, *bc, *br),
            _ => return Ok(None),
        };
        if ac != br {
            return Ok(None);
        }
        let mut regs = Vec::new();
        for c in 0..u32::from(bc) {
            for r in 0..u32::from(ar) {
                let pairs = (0..u32::from(ac)).map(|k| {
                    (
                        a.regs.get(k * u32::from(ar) + r),
                        b.regs.get(c * u32::from(br) + k),
                    )
                });
                regs.push(self.dot(pairs)?);
            }
        }
        let ty = match (&a.ty, &b.ty) {
            (Ty::Mat(..), Ty::Mat(..)) => Ty::Mat(bc, ar),
            (Ty::Mat(..), _) => Ty::Vec(Base::Float, ar),
            _ => Ty::Vec(Base::Float, bc),
        };
        self.gather(ty, &regs).map(Some)
    }

    fn convert(&mut self, r: R, from: Base, to: Base) -> Result<R> {
        use Base::{Bool, Float, Int, Uint};
        let kind = match (from, to) {
            (Float, Int) => Un::F2I,
            (Float, Uint) => Un::F2U,
            (Int, Float) => Un::I2F,
            (Uint, Float) => Un::U2F,
            (Bool, Float) => Un::B2F,
            (Bool, Int | Uint) => Un::B2I,
            (Float, Bool) => Un::F2B,
            (Int | Uint, Bool) => Un::I2B,
            _ => return Ok(r),
        };
        self.un(kind, r)
    }

    fn construct(&mut self, spec: &TypeSpec, args: &[Val]) -> Result<Val> {
        let ty = match &spec.array {
            Some(None) => Ty::Array(
                Rc::new(self.named_type(&spec.name)?),
                (args.len() as u32).max(1),
            ),
            _ => self.resolve(spec)?,
        };
        let bad = |c: &Self| {
            c.fail(format!(
                "'constructor' : wrong arguments for '{}'",
                ty.show()
            ))
        };
        let parts: Option<Vec<Ty>> = match &ty {
            Ty::Struct(s) => Some(s.fields.iter().map(|(_, ty, _)| ty.clone()).collect()),
            Ty::Array(of, n) if *n as usize == args.len() => Some(vec![(**of).clone(); args.len()]),
            _ => None,
        };
        if let Some(parts) = parts {
            if parts.len() != args.len() || parts.iter().zip(args).any(|(ty, v)| *ty != v.ty) {
                return bad(self);
            }
            let regs: Vec<R> = args.iter().flat_map(|v| v.regs.iter()).collect();
            return self.gather(ty.clone(), &regs);
        }
        let Some(base) = ty.base() else {
            return bad(self);
        };
        let need = ty.slots();
        // One scalar fills a vector, or the diagonal of a matrix.
        if let ([v], true) = (args, args.iter().all(|v| v.regs.len() == 1)) {
            let Some(from) = v.ty.base() else {
                return bad(self);
            };
            let r = self.convert(v.regs.get(0), from, base)?;
            let zero = self.float(0.0)?;
            let regs: Vec<R> = match &ty {
                Ty::Mat(_, rows) => (0..need)
                    .map(|i| {
                        let rows = u32::from(*rows);
                        if i / rows == i % rows { r } else { zero }
                    })
                    .collect(),
                _ => vec![r; need as usize],
            };
            return self.gather(ty, &regs);
        }
        if let (
            [
                Val {
                    ty: Ty::Mat(c, r),
                    regs: from,
                },
            ],
            Ty::Mat(_, rows),
        ) = (args, &ty)
        {
            let (c, r, rows) = (u32::from(*c), u32::from(*r), u32::from(*rows));
            let mut regs = Vec::new();
            for i in 0..need {
                let (col, row) = (i / rows, i % rows);
                regs.push(if col < c && row < r {
                    from.get(col * r + row)
                } else {
                    self.float(if col == row { 1.0 } else { 0.0 })?
                });
            }
            return self.gather(ty, &regs);
        }
        let mut regs = Vec::new();
        for v in args {
            let Some(from) = v.ty.base() else {
                return bad(self);
            };
            if regs.len() as u32 >= need {
                return self.fail("'constructor' : too many arguments");
            }
            for r in v.regs.iter() {
                if (regs.len() as u32) < need {
                    regs.push(self.convert(r, from, base)?);
                } else if matches!(ty, Ty::Mat(..)) {
                    return bad(self);
                }
            }
        }
        if (regs.len() as u32) < need {
            return self.fail("'constructor' : not enough data provided for construction");
        }
        self.gather(ty, &regs)
    }

    // --------------------------------------------------------------- types

    fn named_type(&mut self, name: &TypeName) -> Result<Ty> {
        Ok(match name {
            TypeName::Void => Ty::Void,
            TypeName::Vec(b, n) => Ty::Vec(*b, *n),
            TypeName::Mat(c, r) => Ty::Mat(*c, *r),
            TypeName::Sampler2D => Ty::Sampler2D,
            TypeName::SamplerCube => Ty::SamplerCube,
            TypeName::Struct(name) => Ty::Struct(self.struct_type(name)?),
        })
    }

    fn struct_type(&mut self, name: &Name) -> Result<Rc<StructTy>> {
        if let Some(s) = self.structs.get(name) {
            return Ok(Rc::clone(s));
        }
        let tree = self.tree;
        let Some(def) = tree.structs.iter().find(|s| s.name == *name) else {
            return self.fail(format!("'{name}' : undeclared identifier"));
        };
        self.deeper(|c| {
            let mut fields = Vec::new();
            let (mut slots, mut depth) = (0u32, 1);
            for (field, spec) in &def.fields {
                c.line = def.line;
                let ty = c.resolve(spec)?;
                let inner = match &ty {
                    Ty::Struct(s) => s.depth,
                    Ty::Array(of, _) => match &**of {
                        Ty::Struct(s) => s.depth,
                        _ => 0,
                    },
                    _ => 0,
                };
                depth = depth.max(inner + 1);
                let at = slots;
                slots = slots.saturating_add(ty.slots());
                fields.push((Rc::clone(field), ty, at));
            }
            if slots > MAX_SLOTS || depth > 16 {
                return c.fail(format!("'{name}' : the structure is too large"));
            }
            let s = Rc::new(StructTy {
                name: Rc::clone(name),
                fields,
                slots,
                depth,
            });
            c.structs.insert(Rc::clone(name), Rc::clone(&s));
            Ok(s)
        })
    }

    fn resolve(&mut self, spec: &TypeSpec) -> Result<Ty> {
        let ty = self.named_type(&spec.name)?;
        let Some(size) = &spec.array else {
            return Ok(ty);
        };
        let Some(size) = size else {
            return self.fail("the size of the array is missing");
        };
        let v = self.eval(size)?;
        let n = match self.known(v.regs.get(0)) {
            Some(n) if v.ty == INT || v.ty == UINT => n,
            _ => return self.fail("array size must be a constant integer expression"),
        };
        if n == 0 || n > MAX_SLOTS || ty == Ty::Void || ty.slots().saturating_mul(n) > MAX_SLOTS {
            return self.fail("array size must be greater than zero and not too large");
        }
        Ok(Ty::Array(Rc::new(ty), n))
    }

    // -------------------------------------------------------- declarations

    fn insert(&mut self, name: &Name, var: Var) -> Result<()> {
        let Some(scope) = self.scopes.last_mut() else {
            return Ok(());
        };
        if scope.insert(Rc::clone(name), var).is_some() {
            return self.fail(format!("'{name}' : redefinition"));
        }
        Ok(())
    }

    /// Declares a variable inside a function, or a plain global one.
    fn declare(&mut self, item: &Declared, constant: bool) -> Result<()> {
        self.line = item.line;
        // `float a[] = float[](...)` takes its size from the value.
        let unsized_array = matches!(item.ty.array, Some(None)) && item.init.is_some();
        let ty = if unsized_array {
            Ty::Void
        } else {
            self.resolve(&item.ty)?
        };
        if ty == Ty::Void && !unsized_array {
            return self.fail(format!("'{}' : illegal use of type 'void'", item.name));
        }
        if matches!(ty, Ty::Sampler2D | Ty::SamplerCube) {
            return self.fail(format!("'{}' : samplers must be uniform", item.name));
        }
        let writable = !constant && self.tree.written.contains(&item.name);
        let usage = if writable { Use::Variable } else { Use::Fixed };
        let mut var = Var {
            regs: Regs::Range(0, 0),
            region: if constant { None } else { Some(self.region) },
            mark: Mark::Nothing,
            ty,
        };
        let Some(init) = &item.init else {
            if constant {
                return self.fail(format!("'{}' : constants need a value", item.name));
            }
            let n = var.ty.slots();
            let first = self.alloc(n, usage)?;
            if self.scopes.len() == 1 {
                self.cleared.push((first, n));
            } else {
                let zero = self.constant(0)?;
                for i in 0..n {
                    self.emit(Op::Mov(first + i as R, zero))?;
                }
            }
            var.regs = Regs::Range(first, n);
            return self.insert(&item.name, var);
        };
        // The variable gets its registers first, so that those used to
        // compute the value are free again afterwards.
        let n = var.ty.slots();
        let first = self.alloc(n, usage)?;
        let v = self.eval(init)?;
        self.line = item.line;
        if unsized_array {
            if !matches!(v.ty, Ty::Array(..)) {
                return self.fail(format!("'{}' : an array is needed", item.name));
            }
            let first = self.copy(v.regs, usage)?;
            var.regs = Regs::Range(first, v.regs.len());
            var.ty = v.ty;
            return self.insert(&item.name, var);
        }
        if v.ty != var.ty {
            return self.fail(format!(
                "'=' : cannot convert from '{}' to '{}'",
                v.ty.show(),
                var.ty.show()
            ));
        }
        // A value that never changes needs no copy.
        let shared = !writable && n <= 16 && v.regs.iter().all(|r| self.usage(r) == Use::Fixed);
        if shared {
            var.regs = v.regs;
        } else {
            var.regs = Regs::Range(first, n);
            let place = Place {
                ty: v.ty.clone(),
                regs: var.regs,
                offset: None,
                region: Some(self.region),
            };
            self.store(&place, &v)?;
        }
        self.next = usize::from(first) + if shared { 0 } else { n as usize };
        self.insert(&item.name, var)
    }

    fn builtin(&mut self, name: &str, ty: Ty, writable: bool, mark: Mark) -> Result<R> {
        let n = ty.slots();
        let usage = if writable { Use::Variable } else { Use::Fixed };
        let first = self.alloc(n, usage)?;
        if writable {
            self.cleared.push((first, n));
        }
        let var = Var {
            ty,
            regs: Regs::Range(first, n),
            region: writable.then_some(self.region),
            mark,
        };
        self.insert(&name.into(), var)?;
        Ok(first)
    }

    fn fixed_variables(&mut self) -> Result<()> {
        let vec4 = Ty::Vec(Base::Float, 4);
        let none = Mark::Nothing;
        if !self.fragment {
            self.fixed.position = self.builtin("gl_Position", vec4, true, none)?;
            self.fixed.point_size = self.builtin("gl_PointSize", FLOAT, true, none)?;
            self.fixed.vertex_id = self.builtin("gl_VertexID", INT, false, none)?;
            self.fixed.instance_id = self.builtin("gl_InstanceID", INT, false, none)?;
            return Ok(());
        }
        self.fixed.frag_coord = self.builtin("gl_FragCoord", vec4.clone(), false, none)?;
        self.fixed.front_facing = self.builtin("gl_FrontFacing", BOOL, false, none)?;
        let vec2 = Ty::Vec(Base::Float, 2);
        self.fixed.point_coord = self.builtin("gl_PointCoord", vec2, false, Mark::PointCoord)?;
        let color = self.builtin("gl_FragColor", vec4.clone(), true, Mark::FragColor)?;
        self.fixed.color = color;
        self.fixed.color_slots = 4;
        let data = Var {
            ty: Ty::Array(Rc::new(vec4), 1),
            regs: Regs::Range(color, 4),
            region: Some(self.region),
            mark: Mark::FragColor,
        };
        self.insert(&"gl_FragData".into(), data)?;
        self.frag_depth = self.builtin("gl_FragDepth", FLOAT, true, Mark::FragDepth)?;
        let depth = Var {
            ty: FLOAT,
            regs: Regs::Range(self.frag_depth, 1),
            region: Some(self.region),
            mark: Mark::FragDepth,
        };
        self.insert(&"gl_FragDepthEXT".into(), depth)
    }

    fn global(&mut self, global: &Global) -> Result<()> {
        let item = &global.item;
        let writable = match global.storage {
            Storage::Plain => return self.declare(item, false),
            Storage::Const => return self.declare(item, true),
            Storage::VaryingOut | Storage::Color => true,
            _ => false,
        };
        self.line = item.line;
        if item.init.is_some() {
            return self.fail(format!("'{}' : cannot have a value here", item.name));
        }
        let ty = self.resolve(&item.ty)?;
        let n = ty.slots();
        let usage = if writable { Use::Variable } else { Use::Fixed };
        let first = self.alloc(n, usage)?;
        if writable {
            self.cleared.push((first, n));
        }
        let (element, count) = match &ty {
            Ty::Array(of, n) => ((**of).clone(), *n),
            _ => (ty.clone(), 1),
        };
        let port = Port {
            name: item.name.to_string(),
            kind: element.gl_type(),
            slots: element.slots(),
            count,
            array: matches!(ty, Ty::Array(..)),
            reg: first,
            location: global.location,
            flat: global.flat,
            used: false,
        };
        let numbers = matches!(element, Ty::Vec(..) | Ty::Mat(..));
        let total = |ports: &[Port]| ports.iter().map(|p| p.slots * p.count).sum::<u32>();
        let mark = match global.storage {
            Storage::Uniform => {
                let from = self.uniforms.len();
                self.uniform_leaves(item.name.to_string(), &ty, first)?;
                if total(&self.uniforms) > MAX_UNIFORM_SLOTS {
                    return self.fail("too many uniforms");
                }
                Mark::Uniform(from, self.uniforms.len())
            }
            _ if !numbers => {
                return self.fail(format!("'{}' : type not allowed here", item.name));
            }
            Storage::Attribute => {
                self.attributes.push(port);
                Mark::Attribute(self.attributes.len() - 1)
            }
            Storage::Color => {
                self.colors.push(port);
                Mark::Color(self.colors.len() - 1)
            }
            _ => {
                self.varyings.push(port);
                if total(&self.varyings) > MAX_VARYING_SLOTS {
                    return self.fail("too many varyings");
                }
                Mark::Varying(self.varyings.len() - 1)
            }
        };
        let var = Var {
            ty,
            regs: Regs::Range(first, n),
            region: writable.then_some(self.region),
            mark,
        };
        self.insert(&item.name, var)
    }

    /// Lists a uniform, taking structures apart.
    fn uniform_leaves(&mut self, name: String, ty: &Ty, reg: R) -> Result<()> {
        let (element, count, array) = match ty {
            Ty::Array(of, n) => (&**of, *n, true),
            _ => (ty, 1, false),
        };
        if let Ty::Struct(s) = element {
            for i in 0..count {
                let base = reg as u32 + i * s.slots;
                for (field, ty, at) in &s.fields {
                    let name = if array {
                        format!("{name}[{i}].{field}")
                    } else {
                        format!("{name}.{field}")
                    };
                    self.uniform_leaves(name, ty, (base + at) as R)?;
                }
            }
            return Ok(());
        }
        self.uniforms.push(Port {
            name,
            kind: element.gl_type(),
            slots: element.slots(),
            count,
            array,
            reg,
            location: None,
            flat: false,
            used: false,
        });
        Ok(())
    }

    // ---------------------------------------------------------- statements

    fn new_region(&mut self) -> u32 {
        self.last_region += 1;
        self.last_region
    }

    fn take_slots(&mut self, n: u8) -> Result<u8> {
        let first = self.slots;
        if first > 250 - n {
            return self.fail("branches and loops are nested too deeply");
        }
        self.slots += n;
        Ok(first)
    }

    /// Ends a construct: jumps out of it lead to the next operation.
    fn close_exits(&mut self) {
        let to = self.code.len() as u32;
        for at in self.exits.pop().unwrap_or_default() {
            self.set_target(at, to);
        }
    }

    fn set_target(&mut self, at: usize, target: u32) {
        if let Some(
            Op::If { to, .. }
            | Op::Else { to, .. }
            | Op::LoopTest { to, .. }
            | Op::LoopNext { to, .. }
            | Op::JumpNone(to),
        ) = self.code.get_mut(at)
        {
            *to = target;
        }
    }

    /// Leaves the construct if lanes were removed and none is left.
    fn leave_if_empty(&mut self, kills_before: u32) -> Result<()> {
        if self.kills != kills_before {
            let at = self.emit(Op::JumpNone(0))?;
            if let Some(exits) = self.exits.last_mut() {
                exits.push(at);
            }
        }
        Ok(())
    }

    /// Runs `yes` in the lanes where `test` holds and `no` in the others.
    fn branch(
        &mut self,
        test: R,
        yes: impl FnOnce(&mut Self) -> Result<()>,
        no: Option<impl FnOnce(&mut Self) -> Result<()>>,
    ) -> Result<()> {
        let kills = self.kills;
        let slot = self.take_slots(2)?;
        let region = self.region;
        let mut open = self.emit(Op::If {
            c: test,
            slot,
            to: 0,
        })?;
        self.exits.push(Vec::new());
        self.region = self.new_region();
        yes(self)?;
        if let Some(no) = no {
            self.close_exits();
            let at = self.emit(Op::Else { slot, to: 0 })?;
            self.set_target(open, at as u32);
            open = at;
            self.exits.push(Vec::new());
            self.region = self.new_region();
            no(self)?;
        }
        self.close_exits();
        let end = self.emit(Op::Restore(slot))?;
        self.set_target(open, end as u32);
        self.region = region;
        self.slots = slot;
        self.leave_if_empty(kills)
    }

    /// Compiles statements. Returns true if nothing runs after them.
    fn statements(&mut self, body: &[Stmt]) -> Result<bool> {
        for stmt in body {
            if self.statement(stmt)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn scoped(&mut self, part: impl FnOnce(&mut Self) -> Result<bool>) -> Result<bool> {
        let mark = self.next;
        self.scopes.push(HashMap::new());
        let out = part(self)?;
        self.scopes.pop();
        self.next = mark;
        Ok(out)
    }

    fn statement(&mut self, stmt: &Stmt) -> Result<bool> {
        self.deeper(|c| {
            if let Stmt::Declare { constant, items } = stmt {
                for item in items {
                    c.declare(item, *constant)?;
                }
                return Ok(false);
            }
            // Intermediate values are free again after the statement.
            let mark = c.next;
            let out = c.statement_inner(stmt);
            c.next = mark;
            out
        })
    }

    fn statement_inner(&mut self, stmt: &Stmt) -> Result<bool> {
        match stmt {
            Stmt::Block(body) => return self.scoped(|c| c.statements(body)),
            Stmt::Declare { .. } => {}
            Stmt::Expr(e) => self.eval_unused(e)?,
            Stmt::If(test, yes, no) => {
                let test = self.eval_bool(test)?;
                if let Some(v) = self.known(test) {
                    return match (v != 0, no) {
                        (true, _) => self.scoped(|c| c.statement(yes)),
                        (false, Some(no)) => self.scoped(|c| c.statement(no)),
                        (false, None) => Ok(false),
                    };
                }
                self.branch(
                    test,
                    |c| c.scoped(|c| c.statement(yes)).map(|_| ()),
                    no.as_ref()
                        .map(|no| |c: &mut Self| c.scoped(|c| c.statement(no)).map(|_| ())),
                )?;
            }
            Stmt::Loop(start, test, step, body) => {
                let region = self.region;
                self.region = self.new_region();
                self.scoped(|c| {
                    if let Some(start) = start {
                        c.statement(start)?;
                    }
                    c.repeat(test.as_ref(), step.as_ref(), body, true)?;
                    Ok(false)
                })?;
                self.region = region;
            }
            Stmt::DoWhile(body, test) => {
                let region = self.region;
                self.region = self.new_region();
                self.repeat(Some(test), None, body, false)?;
                self.region = region;
            }
            Stmt::Switch(of, cases) => self.switch(of, cases)?,
            Stmt::Return(line, value) => {
                self.line = *line;
                self.give_back(value.as_ref())?;
                return Ok(true);
            }
            Stmt::Break(line) | Stmt::Continue(line) => {
                self.line = *line;
                let next = matches!(stmt, Stmt::Continue(_));
                let found = self.loops.iter().rev().find(|l| !(next && l.is_switch));
                let Some(frame) = found else {
                    return self.fail("'break' or 'continue' : only allowed in loops");
                };
                let from = frame.slot + if next { 2 } else { 1 };
                self.kill(from, false)?;
                return Ok(true);
            }
            Stmt::Discard(line) => {
                self.line = *line;
                if !self.fragment {
                    return self.fail("'discard' : only allowed in fragment shaders");
                }
                self.kill(0, true)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn kill(&mut self, from: u8, discard: bool) -> Result<()> {
        self.kills = self.kills.wrapping_add(1);
        self.emit(Op::Kill {
            from,
            to: self.slots,
            discard,
        })?;
        Ok(())
    }

    fn repeat(
        &mut self,
        test: Option<&Expr>,
        step: Option<&Expr>,
        body: &Stmt,
        test_first: bool,
    ) -> Result<()> {
        let kills = self.kills;
        let slot = self.take_slots(2)?;
        self.emit(Op::LoopBegin(slot))?;
        let head = self.code.len();
        let mut ends = Vec::new();
        let mark = self.next;
        let check = |c: &mut Self, ends: &mut Vec<usize>| -> Result<()> {
            if let Some(test) = test {
                let r = c.eval_bool(test)?;
                ends.push(c.emit(Op::LoopTest { c: r, slot, to: 0 })?);
                c.next = mark;
            }
            Ok(())
        };
        if test_first {
            check(self, &mut ends)?;
        }
        self.loops.push(LoopFrame {
            slot,
            is_switch: false,
        });
        self.exits.push(Vec::new());
        let region = self.region;
        self.region = self.new_region();
        self.scoped(|c| c.statement(body))?;
        self.region = region;
        self.loops.pop();
        self.close_exits();
        ends.push(self.emit(Op::LoopNext { slot, to: 0 })?);
        if !test_first {
            check(self, &mut ends)?;
        }
        if let Some(step) = step {
            self.eval_unused(step)?;
            self.next = mark;
        }
        let body = self.code.get(head..).unwrap_or_default();
        let cost = body
            .iter()
            .fold(4u32, |sum, op| sum.saturating_add(op.cost()));
        self.work = self.work.saturating_add(body.len() / 64);
        self.emit(Op::LoopBack {
            to: head as u32,
            cost,
        })?;
        let end = self.emit(Op::Restore(slot))? as u32;
        for at in ends {
            self.set_target(at, end);
        }
        self.slots = slot;
        self.leave_if_empty(kills)
    }

    fn switch(&mut self, of: &Expr, cases: &[Case]) -> Result<()> {
        let of = self.eval(of)?;
        let of = self.snapshot(of)?;
        if of.ty != INT && of.ty != UINT {
            return self.fail("'switch' : an integer is needed");
        }
        let kills = self.kills;
        let never = self.constant(0)?;
        let mut tests = Vec::new();
        let mut any = never;
        for case in cases {
            let mut test = never;
            for label in case.labels.iter().flatten() {
                let v = self.eval(label)?;
                if v.ty != of.ty {
                    return self.fail("'case' : wrong type");
                }
                let same = self.bin(Bin::IEq, v.regs.get(0), of.regs.get(0))?;
                test = self.bin(Bin::Or, test, same)?;
            }
            any = self.bin(Bin::Or, any, test)?;
            tests.push(test);
        }
        let other = self.un(Un::Not, any)?;
        let slot = self.take_slots(2)?;
        self.emit(Op::LoopBegin(slot))?;
        self.loops.push(LoopFrame {
            slot,
            is_switch: true,
        });
        let region = self.region;
        self.region = self.new_region();
        let entered = self.alloc(1, Use::Variable)?;
        self.emit(Op::Mov(entered, never))?;
        // Leaving the switch early leads to its last operation.
        self.exits.push(Vec::new());
        self.scoped(|c| {
            for (case, test) in cases.iter().zip(tests) {
                let mut test = test;
                if case.labels.iter().any(Option::is_none) {
                    test = c.bin(Bin::Or, test, other)?;
                }
                c.emit(Op::Bin(Bin::Or, entered, entered, test))?;
                c.branch(
                    entered,
                    |c| c.statements(&case.body).map(|_| ()),
                    None::<fn(&mut Self) -> Result<()>>,
                )?;
            }
            Ok(false)
        })?;
        self.loops.pop();
        self.region = region;
        self.close_exits();
        self.emit(Op::Restore(slot))?;
        self.slots = slot;
        self.leave_if_empty(kills)
    }

    // ----------------------------------------------------------- functions

    fn give_back(&mut self, value: Option<&Expr>) -> Result<()> {
        let value = match value {
            Some(e) => Some(self.eval(e)?),
            None => None,
        };
        let Some(frame) = self.frames.last() else {
            return Ok(());
        };
        let (early, slot) = (frame.early, frame.slot);
        let place = Place {
            ty: frame.returns.clone(),
            regs: frame.result,
            offset: None,
            region: Some(frame.region),
        };
        match value {
            None if place.ty == Ty::Void => {}
            Some(v) if v.ty == place.ty && v.ty != Ty::Void => self.store(&place, &v)?,
            _ => {
                return self.fail(format!(
                    "'return' : function return is not matching type '{}'",
                    place.ty.show()
                ));
            }
        }
        if early {
            self.kill(slot + 1, false)?;
        }
        Ok(())
    }

    /// Compiles the body of a function in place.
    fn inline(&mut self, id: usize, result: Regs, vars: Vec<(Name, Var)>) -> Result<()> {
        let Some(signature) = self.signatures.get(id) else {
            return Ok(());
        };
        let function = Rc::clone(&signature.function);
        let returns = signature.returns.clone();
        if self.frames.iter().any(|f| f.id == id) {
            return self.fail(format!("'{}' : recursive function call", function.name));
        }
        self.compiled.insert(id);
        let kills = self.kills;
        let region = self.region;
        let early = function.returns_early;
        let slot = if early { self.take_slots(1)? } else { 0 };
        if early {
            self.emit(Op::Save(slot))?;
            self.exits.push(Vec::new());
            self.region = self.new_region();
        }
        self.frames.push(Frame {
            returns,
            result,
            region,
            early,
            slot,
            first_scope: self.scopes.len(),
            id,
        });
        let loops = std::mem::take(&mut self.loops);
        self.scopes.push(HashMap::new());
        for (name, var) in vars {
            if !name.is_empty() {
                self.insert(&name, var)?;
            }
        }
        self.scoped(|c| c.statements(&function.body))?;
        self.scopes.pop();
        self.loops = loops;
        self.frames.pop();
        if early {
            self.close_exits();
            self.emit(Op::Restore(slot))?;
            self.slots = slot;
            self.region = region;
            self.leave_if_empty(kills)?;
        }
        Ok(())
    }

    fn call(&mut self, line: u32, name: &Name, args: &[Expr]) -> Result<Val> {
        let Some(candidates) = self.by_name.get(name).cloned() else {
            if let ("modf", [x, whole]) = (&**name, args) {
                let x = self.eval(x)?;
                let x = self.snapshot(x)?;
                let place = self.place(whole)?;
                self.line = line;
                if x.ty.base() == Some(Base::Float) && x.ty == place.ty {
                    let whole = self.each(Un::Trunc, &x)?;
                    let rest = self.pairs(Bin::FSub, &x, &whole, x.ty.clone())?;
                    self.assign(&place, whole)?;
                    return Ok(rest);
                }
                return self.fail("'modf' : wrong arguments");
            }
            let args = self.eval_all(args)?;
            self.line = line;
            return self.call_builtin(name, &args);
        };
        // The result comes first, so everything above it can be freed.
        let mark = self.next;
        let most = candidates
            .iter()
            .filter_map(|id| self.signatures.get(*id))
            .map(|s| s.returns.slots())
            .max()
            .unwrap_or(0);
        let result = self.alloc(most, Use::Temp)?;
        let mut places = Vec::with_capacity(args.len());
        for (i, e) in args.iter().enumerate() {
            let mut place = self.place(e)?;
            if place.region.is_none() && args.iter().skip(i + 1).any(|e| e.effects) {
                let v = self.load(&place)?;
                place.regs = self.snapshot(v)?.regs;
                place.offset = None;
            }
            places.push(place);
        }
        self.line = line;
        let found = candidates.iter().copied().find(|id| {
            self.signatures.get(*id).is_some_and(|s| {
                s.params.len() == places.len()
                    && s.params.iter().zip(&places).all(|(ty, p)| *ty == p.ty)
            })
        });
        let Some(id) = found else {
            let mut values = Vec::new();
            for place in &places {
                values.push(self.load(place)?);
            }
            return self.call_builtin(name, &values);
        };
        let Some(signature) = self.signatures.get(id) else {
            return self.fail("no such function");
        };
        let function = Rc::clone(&signature.function);
        let returns = signature.returns.clone();
        let mut vars = Vec::new();
        let mut outs = Vec::new();
        for (param, place) in function.params.iter().zip(&places) {
            let n = place.ty.slots();
            let mut var = Var {
                ty: place.ty.clone(),
                regs: place.regs,
                region: Some(self.region),
                mark: Mark::Nothing,
            };
            if param.pass == Pass::In {
                let v = self.load(place)?;
                let written = self.tree.written.contains(&param.name);
                let changes = v.regs.iter().any(|r| self.usage(r) == Use::Variable);
                if written || changes {
                    let usage = if written { Use::Variable } else { Use::Fixed };
                    var.regs = Regs::Range(self.copy(v.regs, usage)?, n);
                } else {
                    // The function reads the argument where it is.
                    for r in v.regs.iter() {
                        if let Some(u) = self.uses.get_mut(usize::from(r)) {
                            *u = Use::Fixed;
                        }
                    }
                    var.regs = v.regs;
                }
            } else {
                if place.region.is_none() {
                    return self.fail(format!(
                        "'{name}' : an argument for 'out' or 'inout' cannot be assigned to"
                    ));
                }
                let first = if param.pass == Pass::InOut {
                    let v = self.load(place)?;
                    self.copy(v.regs, Use::Variable)?
                } else {
                    let first = self.alloc(n, Use::Variable)?;
                    let zero = self.constant(0)?;
                    for i in 0..n {
                        self.emit(Op::Mov(first + i as R, zero))?;
                    }
                    first
                };
                var.regs = Regs::Range(first, n);
                outs.push((place.clone(), var.regs));
            }
            vars.push((Rc::clone(&param.name), var));
        }
        let n = returns.slots();
        self.inline(id, Regs::Range(result, n), vars)?;
        self.line = line;
        for (place, regs) in outs {
            let ty = place.ty.clone();
            self.store(&place, &Val { ty, regs })?;
        }
        self.next = mark + n as usize;
        Ok(Val {
            ty: returns,
            regs: Regs::Range(result, n),
        })
    }

    fn functions(&mut self) -> Result<()> {
        let tree = self.tree;
        for function in &tree.functions {
            self.line = function.line;
            let mut params = Vec::new();
            for param in &function.params {
                let ty = self.resolve(&param.ty)?;
                if ty == Ty::Void {
                    return self.fail("illegal use of type 'void'");
                }
                params.push(ty);
            }
            let returns = self.resolve(&function.returns)?;
            let list = self.by_name.entry(Rc::clone(&function.name)).or_default();
            let twice = list
                .iter()
                .any(|id| self.signatures.get(*id).is_some_and(|s| s.params == params));
            if twice {
                return self.fail(format!("'{}' : function already has a body", function.name));
            }
            list.push(self.signatures.len());
            self.signatures.push(Signature {
                function: Rc::clone(function),
                params,
                returns,
            });
        }
        let main = self
            .signatures
            .iter()
            .position(|s| &*s.function.name == "main" && s.params.is_empty());
        let Some(main) = main else {
            return fail(0, "Missing main()");
        };
        self.inline(main, Regs::Range(0, 0), Vec::new())?;
        self.close_exits();
        // Functions nobody calls still have to be valid.
        let end = self.code.len();
        let kept = (self.next, self.most, self.fixed, self.frag_color);
        let ports = (
            self.uniforms.clone(),
            self.attributes.clone(),
            self.varyings.clone(),
            self.colors.clone(),
        );
        for id in 0..self.signatures.len() {
            if self.compiled.contains(&id) {
                continue;
            }
            self.exits.push(Vec::new());
            let Some(signature) = self.signatures.get(id) else {
                continue;
            };
            let slots = signature.returns.slots();
            let function = Rc::clone(&signature.function);
            let params = signature.params.clone();
            let result = self.alloc(slots, Use::Temp)?;
            let mut vars = Vec::new();
            for (param, ty) in function.params.iter().zip(params) {
                let n = ty.slots();
                let var = Var {
                    regs: Regs::Range(self.alloc(n, Use::Variable)?, n),
                    ty,
                    region: Some(self.region),
                    mark: Mark::Nothing,
                };
                vars.push((Rc::clone(&param.name), var));
            }
            self.inline(id, Regs::Range(result, slots), vars)?;
            self.exits.pop();
            self.code.truncate(end);
            self.next = kept.0;
        }
        (self.next, self.most, self.fixed, self.frag_color) = kept;
        (self.uniforms, self.attributes, self.varyings, self.colors) = ports;
        Ok(())
    }

    fn finish(mut self) -> Result<Module> {
        if self.fragment && !self.frag_color {
            // The color with location 0, or the only one.
            let first = self
                .colors
                .iter()
                .find(|c| c.location.unwrap_or(0) == 0 && c.kind != 0);
            if let Some(color) = first {
                self.fixed.color = color.reg;
                self.fixed.color_slots = color.slots.min(4);
            }
        }
        let first_constant = self.most;
        let map = |r: R| {
            if r == NONE || usize::from(r) < CONSTANTS {
                r
            } else {
                (usize::from(r) - CONSTANTS + first_constant) as R
            }
        };
        for op in &mut self.code {
            op.remap(map);
        }
        let cost = self.code.iter().map(|op| u64::from(op.cost())).sum();
        Ok(Module {
            code: self.code,
            constants: self.constants,
            first_constant,
            cleared: self.cleared,
            uniforms: self.uniforms,
            attributes: self.attributes,
            varyings: self.varyings,
            fixed: self.fixed,
            es3: self.es3,
            cost,
        })
    }
}

/// "Less than" and "less or equal" for a kind of number.
fn compare_ops(base: Base) -> (Bin, Bin) {
    match base {
        Base::Float => (Bin::FLt, Bin::FLe),
        Base::Uint => (Bin::ULt, Bin::ULe),
        _ => (Bin::ILt, Bin::ILe),
    }
}

/// The value of a `gl_Max...` constant.
fn limit_constant(name: &str) -> Option<u32> {
    Some(match name {
        "gl_MaxVertexAttribs" => gl::LIMIT_ATTRIBS,
        "gl_MaxVertexUniformVectors" | "gl_MaxFragmentUniformVectors" => MAX_UNIFORM_SLOTS / 4,
        "gl_MaxVaryingVectors" => MAX_VARYING_SLOTS / 4,
        "gl_MaxVertexTextureImageUnits" | "gl_MaxTextureImageUnits" => gl::LIMIT_UNITS / 2,
        "gl_MaxCombinedTextureImageUnits" => gl::LIMIT_UNITS,
        "gl_MaxDrawBuffers" => 1,
        _ => return None,
    })
}

/// Compiles source text, on a thread of its own: the compiler is recursive
/// and must not depend on how much stack the caller has left.
pub(crate) fn compile_source(source: &str, fragment: bool) -> Result<Module> {
    let work = || {
        let source = crate::token::preprocess(source)?;
        let es3 = source.es3;
        let tree = crate::parse::parse(source, fragment)?;
        compile(&tree, fragment, es3)
    };
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(scope, work)
            .ok()
            .and_then(|thread| thread.join().ok())
            .unwrap_or_else(|| {
                Err(CompileError {
                    line: 0,
                    message: "the compiler could not run".into(),
                })
            })
    })
}
