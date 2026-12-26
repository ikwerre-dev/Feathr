//! The functions built into GLSL.

use super::{BOOL, Compiler, FLOAT, INT, Ty, Val, compare_ops};
use crate::parse::Base;
use crate::token::Result;
use crate::vm::{Bin, NONE, Op, R, Tri, Un};

/// Functions of one value, applied to each component.
fn plain(name: &str) -> Option<Un> {
    Some(match name {
        "sin" => Un::Sin,
        "cos" => Un::Cos,
        "tan" => Un::Tan,
        "asin" => Un::Asin,
        "acos" => Un::Acos,
        "atan" => Un::Atan,
        "sinh" => Un::Sinh,
        "cosh" => Un::Cosh,
        "tanh" => Un::Tanh,
        "asinh" => Un::Asinh,
        "acosh" => Un::Acosh,
        "atanh" => Un::Atanh,
        "exp" => Un::Exp,
        "log" => Un::Ln,
        "exp2" => Un::Exp2,
        "log2" => Un::Log2,
        "sqrt" => Un::Sqrt,
        "inversesqrt" => Un::InvSqrt,
        "abs" => Un::FAbs,
        "sign" => Un::Sign,
        "floor" => Un::Floor,
        "ceil" => Un::Ceil,
        "fract" => Un::Fract,
        "trunc" => Un::Trunc,
        "round" => Un::Round,
        "roundEven" => Un::RoundEven,
        _ => return None,
    })
}

fn is_vector(ty: &Ty) -> bool {
    matches!(ty, Ty::Vec(_, n) if *n > 1)
}

impl Compiler<'_> {
    pub(super) fn call_builtin(&mut self, name: &str, args: &[Val]) -> Result<Val> {
        if let Some(v) = self.builtin_value(name, args)? {
            return Ok(v);
        }
        let types: Vec<String> = args.iter().map(|v| v.ty.show()).collect();
        self.fail(format!(
            "'{name}' : no matching overloaded function found for ({})",
            types.join(", ")
        ))
    }

    fn builtin_value(&mut self, name: &str, args: &[Val]) -> Result<Option<Val>> {
        let floats =
            !args.is_empty() && args.iter().all(|v| matches!(v.ty, Ty::Vec(Base::Float, _)));
        if floats {
            if let Some(v) = self.float_function(name, args)? {
                return Ok(Some(v));
            }
        }
        if let Some(v) = self.texture_function(name, args)? {
            return Ok(Some(v));
        }
        if let Some(v) = self.matrix_function(name, args)? {
            return Ok(Some(v));
        }
        self.other_function(name, args)
    }

    /// Applies an operation of three values to matching components.
    fn triples(&mut self, op: Tri, [a, b, c]: [&Val; 3], ty: &Ty) -> Result<Val> {
        let pick = |v: &Val, i: u32| v.regs.get(if v.regs.len() == 1 { 0 } else { i });
        let mut regs = Vec::new();
        for i in 0..ty.slots() {
            regs.push(self.tri(op, pick(a, i), pick(b, i), pick(c, i))?);
        }
        self.gather(ty.clone(), &regs)
    }

    fn inner(&mut self, a: &Val, b: &Val) -> Result<R> {
        let pairs: Vec<(R, R)> = a.regs.iter().zip(b.regs.iter()).collect();
        self.dot(pairs)
    }

    fn scaled(&mut self, v: &Val, by: R) -> Result<Val> {
        let by = self.single(FLOAT, by);
        self.pairs(Bin::FMul, v, &by, v.ty.clone())
    }

    /// Functions whose arguments are all floats or vectors of floats.
    fn float_function(&mut self, name: &str, args: &[Val]) -> Result<Option<Val>> {
        let Some(first) = args.first() else {
            return Ok(None);
        };
        let ty = first.ty.clone();
        let same = args.iter().all(|v| v.ty == ty);
        // Second and later arguments may be scalars.
        let loose = args.iter().skip(1).all(|v| v.ty == ty || v.ty == FLOAT);
        Ok(Some(match (name, args) {
            (_, [x]) if plain(name).is_some() => {
                let Some(op) = plain(name) else {
                    return Ok(None);
                };
                self.each(op, x)?
            }
            ("radians" | "degrees", [x]) => {
                let factor = if name == "radians" {
                    std::f32::consts::PI / 180.0
                } else {
                    180.0 / std::f32::consts::PI
                };
                let factor = self.float(factor)?;
                self.scaled(x, factor)?
            }
            ("atan", [y, x]) if same => self.pairs(Bin::Atan2, y, x, ty)?,
            ("pow", [x, y]) if same => self.pairs(Bin::Pow, x, y, ty)?,
            ("mod", [x, y]) if loose => self.pairs(Bin::FMod, x, y, ty)?,
            ("min", [x, y]) if loose => self.pairs(Bin::FMin, x, y, ty)?,
            ("max", [x, y]) if loose => self.pairs(Bin::FMax, x, y, ty)?,
            ("step", [edge, x]) if same || edge.ty == FLOAT => {
                self.pairs(Bin::Step, edge, x, x.ty.clone())?
            }
            ("clamp", [x, low, high]) if loose && low.ty == high.ty => {
                self.triples(Tri::Clamp, [x, low, high], &ty)?
            }
            ("mix", [x, y, t]) if x.ty == y.ty && loose => {
                self.triples(Tri::Mix, [x, y, t], &ty)?
            }
            ("smoothstep", [low, high, x]) if low.ty == high.ty && (same || low.ty == FLOAT) => {
                self.triples(Tri::Smoothstep, [low, high, x], &x.ty)?
            }
            ("length", [x]) => {
                let r = self.length(x)?;
                self.single(FLOAT, r)
            }
            ("distance", [x, y]) if same => {
                let d = self.pairs(Bin::FSub, x, y, ty)?;
                let r = self.length(&d)?;
                self.single(FLOAT, r)
            }
            ("dot", [x, y]) if same => {
                let r = self.inner(x, y)?;
                self.single(FLOAT, r)
            }
            ("normalize", [x]) => {
                let square = self.inner(x, x)?;
                let by = self.un(Un::InvSqrt, square)?;
                self.scaled(x, by)?
            }
            ("cross", [x, y]) if same && ty.slots() == 3 => {
                let mut regs = Vec::new();
                for (i, j) in [(1, 2), (2, 0), (0, 1)] {
                    let a = self.bin(Bin::FMul, x.regs.get(i), y.regs.get(j))?;
                    let b = self.bin(Bin::FMul, x.regs.get(j), y.regs.get(i))?;
                    regs.push(self.bin(Bin::FSub, a, b)?);
                }
                self.gather(ty, &regs)?
            }
            ("faceforward", [n, i, reference]) if same => {
                let d = self.inner(reference, i)?;
                let zero = self.float(0.0)?;
                let keep = self.bin(Bin::FLt, d, zero)?;
                let mut regs = Vec::new();
                for r in n.regs.iter() {
                    let other = self.un(Un::FNeg, r)?;
                    regs.push(self.tri(Tri::Select, keep, r, other)?);
                }
                self.gather(ty, &regs)?
            }
            ("reflect", [i, n]) if same => {
                // i - 2 * dot(n, i) * n
                let d = self.inner(n, i)?;
                let factor = self.float(-2.0)?;
                let d = self.bin(Bin::FMul, d, factor)?;
                let d = self.single(FLOAT, d);
                self.triples(Tri::Mad, [n, &d, i], &ty)?
            }
            ("refract", [i, n, eta]) if i.ty == n.ty && eta.ty == FLOAT => {
                let eta = eta.regs.get(0);
                let (zero, one) = (self.float(0.0)?, self.float(1.0)?);
                let d = self.inner(n, i)?;
                let d2 = self.bin(Bin::FMul, d, d)?;
                let rest = self.bin(Bin::FSub, one, d2)?;
                let eta2 = self.bin(Bin::FMul, eta, eta)?;
                let part = self.bin(Bin::FMul, eta2, rest)?;
                let k = self.bin(Bin::FSub, one, part)?;
                let positive = self.bin(Bin::FMax, k, zero)?;
                let root = self.un(Un::Sqrt, positive)?;
                let factor = self.tri(Tri::Mad, eta, d, root)?;
                let through = self.bin(Bin::FLe, zero, k)?;
                let mut regs = Vec::new();
                for (i, n) in i.regs.iter().zip(n.regs.iter()) {
                    let a = self.bin(Bin::FMul, eta, i)?;
                    let b = self.bin(Bin::FMul, factor, n)?;
                    let r = self.bin(Bin::FSub, a, b)?;
                    regs.push(self.tri(Tri::Select, through, r, zero)?);
                }
                self.gather(ty, &regs)?
            }
            ("dFdx" | "dFdy" | "fwidth", [x]) if self.fragment => {
                let mut regs = Vec::new();
                for r in x.regs.iter() {
                    regs.push(self.derivative(name, r)?);
                }
                self.gather(ty, &regs)?
            }
            ("isnan" | "isinf", [x]) => {
                let op = if name == "isnan" {
                    Un::IsNan
                } else {
                    Un::IsInf
                };
                let mut v = self.each(op, x)?;
                v.ty = Ty::Vec(Base::Bool, ty.slots() as u8);
                v
            }
            ("floatBitsToInt" | "floatBitsToUint", [x]) => {
                let base = if name.ends_with("Uint") {
                    Base::Uint
                } else {
                    Base::Int
                };
                Val {
                    ty: Ty::Vec(base, ty.slots() as u8),
                    regs: x.regs,
                }
            }
            _ => return Ok(None),
        }))
    }

    fn length(&mut self, v: &Val) -> Result<R> {
        if v.regs.len() == 1 {
            return self.un(Un::FAbs, v.regs.get(0));
        }
        let square = self.inner(v, v)?;
        self.un(Un::Sqrt, square)
    }

    fn derivative(&mut self, name: &str, r: R) -> Result<R> {
        if self.known(r).is_some() {
            return self.float(0.0);
        }
        let one = |c: &mut Self, across: bool| -> Result<R> {
            let d = c.alloc(1, super::Use::Temp)?;
            c.emit(if across { Op::Dx(d, r) } else { Op::Dy(d, r) })?;
            Ok(d)
        };
        match name {
            "dFdx" => one(self, true),
            "dFdy" => one(self, false),
            _ => {
                let (x, y) = (one(self, true)?, one(self, false)?);
                let (x, y) = (self.un(Un::FAbs, x)?, self.un(Un::FAbs, y)?);
                self.bin(Bin::FAdd, x, y)
            }
        }
    }

    fn texture_function(&mut self, name: &str, args: &[Val]) -> Result<Option<Val>> {
        let Some((sampler, rest)) = args.split_first() else {
            return Ok(None);
        };
        let cube = match sampler.ty {
            Ty::Sampler2D => false,
            Ty::SamplerCube => true,
            _ => return Ok(None),
        };
        let s = sampler.regs.get(0);
        if name == "textureSize" {
            let [lod] = rest else {
                return Ok(None);
            };
            if lod.ty != INT {
                return Ok(None);
            }
            let d = self.alloc(2, super::Use::Temp)?;
            self.emit(Op::Size {
                d,
                s,
                lod: lod.regs.get(0),
            })?;
            return Ok(Some(Val {
                ty: Ty::Vec(Base::Int, 2),
                regs: super::Regs::Range(d, 2),
            }));
        }
        let Some((at, rest)) = rest.split_first() else {
            return Ok(None);
        };
        let get = |i: u32| at.regs.get(i);
        if name == "texelFetch" {
            let [lod] = rest else {
                return Ok(None);
            };
            if cube || at.ty != Ty::Vec(Base::Int, 2) || lod.ty != INT {
                return Ok(None);
            }
            let d = self.alloc(4, super::Use::Temp)?;
            self.emit(Op::Fetch {
                d,
                s,
                x: get(0),
                y: get(1),
                lod: lod.regs.get(0),
            })?;
            return Ok(Some(self.color_value(d)));
        }
        let Ty::Vec(Base::Float, n) = at.ty else {
            return Ok(None);
        };
        // The last argument is a bias, which is ignored, or a level.
        let explicit = name.contains("Lod");
        let lod = match rest {
            [] if !explicit => NONE,
            [bias] if bias.ty == FLOAT && !explicit => NONE,
            [lod] if lod.ty == FLOAT => lod.regs.get(0),
            [_, _] if name.contains("Grad") => NONE,
            _ => return Ok(None),
        };
        let projected = name.contains("Proj");
        let known = match name {
            "texture" | "textureLod" | "textureGrad" => self.es3 && n == if cube { 3 } else { 2 },
            "texture2D" | "texture2DLod" | "texture2DLodEXT" | "texture2DGradEXT" => {
                !cube && n == 2
            }
            "textureCube" | "textureCubeLod" | "textureCubeLodEXT" | "textureCubeGradEXT" => {
                cube && n == 3
            }
            "texture2DProj" | "texture2DProjLod" | "texture2DProjLodEXT" => !cube && n >= 3,
            "textureProj" | "textureProjLod" => self.es3 && !cube && n >= 3,
            _ => false,
        };
        if !known {
            return Ok(None);
        }
        let (mut u, mut v) = (get(0), get(1));
        if projected {
            let q = get(u32::from(n) - 1);
            u = self.bin(Bin::FDiv, u, q)?;
            v = self.bin(Bin::FDiv, v, q)?;
        }
        let d = self.alloc(4, super::Use::Temp)?;
        self.emit(if cube {
            Op::TexCube {
                d,
                s,
                u,
                v,
                w: get(2),
            }
        } else {
            Op::Tex { d, s, u, v, lod }
        })?;
        Ok(Some(self.color_value(d)))
    }

    fn color_value(&self, first: R) -> Val {
        Val {
            ty: Ty::Vec(Base::Float, 4),
            regs: super::Regs::Range(first, 4),
        }
    }

    fn matrix_function(&mut self, name: &str, args: &[Val]) -> Result<Option<Val>> {
        Ok(Some(match (name, args) {
            ("matrixCompMult", [a, b]) if a.ty == b.ty && matches!(a.ty, Ty::Mat(..)) => {
                self.pairs(Bin::FMul, a, b, a.ty.clone())?
            }
            ("outerProduct", [a, b]) => {
                let (Ty::Vec(Base::Float, r), Ty::Vec(Base::Float, c)) = (&a.ty, &b.ty) else {
                    return Ok(None);
                };
                if *r < 2 || *c < 2 {
                    return Ok(None);
                }
                let mut regs = Vec::new();
                for x in b.regs.iter() {
                    for y in a.regs.iter() {
                        regs.push(self.bin(Bin::FMul, x, y)?);
                    }
                }
                self.gather(Ty::Mat(*c, *r), &regs)?
            }
            ("transpose", [m]) => {
                let Ty::Mat(c, r) = m.ty else {
                    return Ok(None);
                };
                let mut regs = Vec::new();
                for row in 0..u32::from(r) {
                    for col in 0..u32::from(c) {
                        regs.push(m.regs.get(col * u32::from(r) + row));
                    }
                }
                self.gather(Ty::Mat(r, c), &regs)?
            }
            ("determinant" | "inverse", [m]) => {
                let Ty::Mat(n, rows) = m.ty else {
                    return Ok(None);
                };
                if n != rows {
                    return Ok(None);
                }
                let n = u32::from(n);
                let at = |c: u32, r: u32| m.regs.get(c * n + r);
                let all: Vec<u32> = (0..n).collect();
                let whole = self.determinant(&at, &all, &all)?;
                if name == "determinant" {
                    return Ok(Some(self.single(FLOAT, whole)));
                }
                let one = self.float(1.0)?;
                let scale = self.bin(Bin::FDiv, one, whole)?;
                let minus = self.un(Un::FNeg, scale)?;
                let mut regs = Vec::new();
                for c in 0..n {
                    for r in 0..n {
                        // The cofactor of the mirrored position.
                        let cols: Vec<u32> = (0..n).filter(|i| *i != r).collect();
                        let rows: Vec<u32> = (0..n).filter(|i| *i != c).collect();
                        let minor = self.determinant(&at, &cols, &rows)?;
                        let by = if (c + r) % 2 == 0 { scale } else { minus };
                        regs.push(self.bin(Bin::FMul, minor, by)?);
                    }
                }
                self.gather(m.ty.clone(), &regs)?
            }
            _ => return Ok(None),
        }))
    }

    /// Determinant of the part of a matrix in the given columns and rows,
    /// expanded along the first column.
    fn determinant(&mut self, at: &dyn Fn(u32, u32) -> R, cols: &[u32], rows: &[u32]) -> Result<R> {
        let Some((first, cols)) = cols.split_first() else {
            return self.float(1.0);
        };
        if let [row] = rows {
            return Ok(at(*first, *row));
        }
        let mut sum = None;
        for (i, row) in rows.iter().enumerate() {
            let rest: Vec<u32> = rows.iter().copied().filter(|r| r != row).collect();
            let minor = self.determinant(at, cols, &rest)?;
            let part = self.bin(Bin::FMul, at(*first, *row), minor)?;
            sum = Some(match sum {
                None => part,
                Some(sum) if i % 2 == 1 => self.bin(Bin::FSub, sum, part)?,
                Some(sum) => self.bin(Bin::FAdd, sum, part)?,
            });
        }
        match sum {
            Some(r) => Ok(r),
            None => self.float(1.0),
        }
    }

    /// Functions on integers and booleans, and comparisons of vectors.
    fn other_function(&mut self, name: &str, args: &[Val]) -> Result<Option<Val>> {
        let Some(first) = args.first() else {
            return Ok(None);
        };
        let Ty::Vec(base, n) = first.ty else {
            return Ok(None);
        };
        let ty = first.ty.clone();
        let one = Ty::Vec(base, 1);
        let loose = args.iter().skip(1).all(|v| v.ty == ty || v.ty == one);
        let flags = Ty::Vec(Base::Bool, n);
        let signed = base == Base::Int;
        let whole = signed || base == Base::Uint;
        Ok(Some(match (name, args) {
            ("abs", [x]) if signed => self.each(Un::IAbs, x)?,
            ("sign", [x]) if signed => self.each(Un::ISign, x)?,
            ("min", [x, y]) if whole && loose => {
                self.pairs(if signed { Bin::IMin } else { Bin::UMin }, x, y, ty)?
            }
            ("max", [x, y]) if whole && loose => {
                self.pairs(if signed { Bin::IMax } else { Bin::UMax }, x, y, ty)?
            }
            ("clamp", [x, low, high]) if whole && loose => {
                let (max, min) = if signed {
                    (Bin::IMax, Bin::IMin)
                } else {
                    (Bin::UMax, Bin::UMin)
                };
                let v = self.pairs(max, x, low, ty.clone())?;
                self.pairs(min, &v, high, ty)?
            }
            ("intBitsToFloat", [x]) if signed => Val {
                ty: Ty::Vec(Base::Float, n),
                regs: x.regs,
            },
            ("uintBitsToFloat", [x]) if base == Base::Uint => Val {
                ty: Ty::Vec(Base::Float, n),
                regs: x.regs,
            },
            ("lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual", [x, y])
                if x.ty == y.ty && is_vector(&ty) && base != Base::Bool =>
            {
                let (less, or_equal) = compare_ops(base);
                let op = if name.ends_with("Equal") {
                    or_equal
                } else {
                    less
                };
                let (x, y) = if name.starts_with("less") {
                    (x, y)
                } else {
                    (y, x)
                };
                self.pairs(op, x, y, flags)?
            }
            ("equal" | "notEqual", [x, y]) if x.ty == y.ty && is_vector(&ty) => {
                let op = match (base, name) {
                    (Base::Float, "equal") => Bin::FEq,
                    (Base::Float, _) => Bin::FNe,
                    (_, "equal") => Bin::IEq,
                    _ => Bin::INe,
                };
                self.pairs(op, x, y, flags)?
            }
            ("any" | "all", [x]) if base == Base::Bool && is_vector(&ty) => {
                let op = if name == "any" { Bin::Or } else { Bin::And };
                let mut out = x.regs.get(0);
                for r in x.regs.iter().skip(1) {
                    out = self.bin(op, out, r)?;
                }
                self.single(BOOL, out)
            }
            ("not", [x]) if base == Base::Bool && is_vector(&ty) => self.each(Un::Not, x)?,
            // With a boolean the value is picked, not blended.
            ("mix", [x, y, pick]) if x.ty == y.ty && pick.ty == flags => {
                self.triples(Tri::Select, [pick, y, x], &ty)?
            }
            _ => return Ok(None),
        }))
    }
}
