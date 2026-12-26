//! Linked programs: matching the two shaders and keeping uniform values.

use std::collections::HashMap;
use std::sync::Arc;

use crate::compile::{Module, Port};
use crate::consts as gl;
use crate::parse::Base;
use crate::raster::Route;
use crate::vm::R;

/// A uniform of a program, shared by both shaders.
#[derive(Debug, Clone)]
pub(crate) struct Uniform {
    pub(crate) name: String,
    pub(crate) kind: u32,
    /// Values of one element, and number of elements.
    pub(crate) slots: u32,
    pub(crate) count: u32,
    pub(crate) array: bool,
    vertex: Option<R>,
    fragment: Option<R>,
    /// Position of the first value in [`Linked::values`].
    first: usize,
    /// Location of the first element; the others follow.
    location: i32,
}

/// A vertex attribute that the program uses.
#[derive(Debug, Clone)]
pub(crate) struct Attribute {
    pub(crate) name: String,
    pub(crate) kind: u32,
    pub(crate) slots: u32,
    /// Vertex attributes it takes: the columns of a matrix, else one.
    pub(crate) columns: u32,
    pub(crate) location: u32,
    pub(crate) reg: R,
}

/// A program ready to draw with.
#[derive(Debug)]
pub(crate) struct Linked {
    pub(crate) vertex: Arc<Module>,
    pub(crate) fragment: Arc<Module>,
    pub(crate) uniforms: Vec<Uniform>,
    pub(crate) attributes: Vec<Attribute>,
    pub(crate) routes: Vec<Route>,
    values: Vec<u32>,
}

/// How many vertex attributes a type takes.
fn columns(kind: u32) -> u32 {
    match kind {
        gl::FLOAT_MAT2 | gl::FLOAT_MAT2X3 | gl::FLOAT_MAT2X4 => 2,
        gl::FLOAT_MAT3 | gl::FLOAT_MAT3X2 | gl::FLOAT_MAT3X4 => 3,
        gl::FLOAT_MAT4 | gl::FLOAT_MAT4X2 | gl::FLOAT_MAT4X3 => 4,
        _ => 1,
    }
}

/// Links two compiled shaders, or says why they don't fit together.
pub(crate) fn link(
    vertex: &Arc<Module>,
    fragment: &Arc<Module>,
    bound: &HashMap<String, u32>,
) -> Result<Linked, String> {
    if vertex.es3 != fragment.es3 {
        return Err("Versions of the shaders do not match".into());
    }
    let mut routes = Vec::new();
    for want in fragment.varyings.iter().filter(|v| v.used) {
        let Some(have) = vertex.varyings.iter().find(|v| v.name == want.name) else {
            return Err(format!(
                "Varying '{}' is not declared in the vertex shader",
                want.name
            ));
        };
        if have.kind != want.kind || have.count != want.count {
            return Err(format!(
                "Varying '{}' has different types in the shaders",
                want.name
            ));
        }
        for i in 0..(want.slots * want.count) as R {
            routes.push(Route {
                from: have.reg + i,
                to: want.reg + i,
                flat: want.flat,
            });
        }
    }
    let mut uniforms: Vec<Uniform> = Vec::new();
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    let (mut first, mut location) = (0usize, 0i32);
    let sides = [(vertex, true), (fragment, false)];
    for (port, is_vertex) in sides
        .iter()
        .flat_map(|(m, v)| m.uniforms.iter().map(move |p| (p, *v)))
        .filter(|(p, _)| p.used)
    {
        if let Some(known) = by_name.get(port.name.as_str()) {
            if let Some(known) = uniforms.get_mut(*known) {
                if known.kind != port.kind || known.count != port.count {
                    return Err(format!(
                        "Uniform '{}' has different types in the shaders",
                        port.name
                    ));
                }
                known.fragment = Some(port.reg);
            }
            continue;
        }
        by_name.insert(&port.name, uniforms.len());
        uniforms.push(Uniform {
            name: port.name.clone(),
            kind: port.kind,
            slots: port.slots,
            count: port.count,
            array: port.array,
            vertex: is_vertex.then_some(port.reg),
            fragment: (!is_vertex).then_some(port.reg),
            first,
            location,
        });
        first += (port.slots * port.count) as usize;
        location += port.count as i32;
    }
    let attributes = place_attributes(&vertex.attributes, bound)?;
    Ok(Linked {
        vertex: Arc::clone(vertex),
        fragment: Arc::clone(fragment),
        uniforms,
        attributes,
        routes,
        values: vec![0; first],
    })
}

fn place_attributes(
    ports: &[Port],
    bound: &HashMap<String, u32>,
) -> Result<Vec<Attribute>, String> {
    let mut out = Vec::new();
    let mut taken = 0u32;
    let used = || ports.iter().filter(|p| p.used);
    let fixed = |p: &Port| p.location.or_else(|| bound.get(&p.name).copied());
    let mut place = |port: &Port, location: Option<u32>| {
        let n = columns(port.kind);
        let mask = |at: u32| ((1u32 << n) - 1) << at;
        let location = match location {
            Some(at) if at.saturating_add(n) <= gl::LIMIT_ATTRIBS => Some(at),
            Some(_) => None,
            None => (0..=gl::LIMIT_ATTRIBS - n).find(|at| taken & mask(*at) == 0),
        };
        let Some(location) = location else {
            return Err(format!("Attribute '{}' does not fit", port.name));
        };
        taken |= mask(location);
        out.push(Attribute {
            name: port.name.clone(),
            kind: port.kind,
            slots: port.slots,
            columns: n,
            location,
            reg: port.reg,
        });
        Ok(())
    };
    for port in used().filter(|p| fixed(p).is_some()) {
        place(port, fixed(port))?;
    }
    for port in used().filter(|p| fixed(p).is_none()) {
        place(port, None)?;
    }
    Ok(out)
}

impl Linked {
    /// Bytes of memory in use, without the shaders.
    pub(crate) fn bytes(&self) -> usize {
        let names: usize = self.uniforms.iter().map(|u| u.name.len() + 80).sum();
        self.values.len() * 4 + names
    }

    /// The location for a name such as `light.color` or `weights[2]`.
    pub(crate) fn location(&self, name: &str) -> Option<i32> {
        let find = |name: &str| self.uniforms.iter().find(|u| u.name == name);
        if let Some(u) = find(name) {
            return Some(u.location);
        }
        let (stem, index) = name.strip_suffix(']')?.rsplit_once('[')?;
        let index: u32 = index.parse().ok()?;
        let u = find(stem)?;
        (u.array && index < u.count).then_some(u.location + index as i32)
    }

    /// The uniform at a location and the element it means.
    fn at(&self, location: i32) -> Option<(&Uniform, u32)> {
        let i = self.uniforms.partition_point(|u| u.location <= location);
        let u = self.uniforms.get(i.checked_sub(1)?)?;
        let element = u32::try_from(location - u.location).ok()?;
        (element < u.count).then_some((u, element))
    }

    /// The texture unit an element of a sampler uniform points to.
    pub(crate) fn sampler_unit(&self, u: &Uniform, element: u32) -> Option<u32> {
        self.values.get(u.first + element as usize).copied()
    }

    /// Kind and values of the uniform at a location.
    pub(crate) fn value(&self, location: i32) -> Option<(u32, &[u32])> {
        let (u, element) = self.at(location)?;
        let from = u.first + (element * u.slots) as usize;
        Some((u.kind, self.values.get(from..from + u.slots as usize)?))
    }

    /// Sets elements from a location on. `size` is the number of values for
    /// one element. Returns the error to report, if any.
    pub(crate) fn set(
        &mut self,
        location: i32,
        base: Base,
        size: u32,
        matrix: bool,
        values: &[u32],
    ) -> Result<(), u32> {
        let Some((u, element)) = self.at(location) else {
            return Err(gl::INVALID_OPERATION);
        };
        if values.is_empty() || size == 0 || values.len() % size as usize != 0 {
            return Err(gl::INVALID_VALUE);
        }
        let want = match u.kind {
            gl::FLOAT | gl::FLOAT_VEC2..=0x8B52 => Some(Base::Float),
            gl::INT | gl::INT_VEC2..=0x8B55 | gl::SAMPLER_2D | gl::SAMPLER_CUBE => Some(Base::Int),
            gl::UNSIGNED_INT | gl::UNSIGNED_INT_VEC2..=0x8DC8 => Some(Base::Uint),
            gl::BOOL | gl::BOOL_VEC2..=0x8B59 => None,
            _ => Some(Base::Float),
        };
        let is_matrix = columns(u.kind) > 1;
        let count = values.len() / size as usize;
        if size != u.slots
            || matrix != is_matrix
            || want.is_some_and(|b| b != base)
            || (count > 1 && !u.array)
        {
            return Err(gl::INVALID_OPERATION);
        }
        let sampler = matches!(u.kind, gl::SAMPLER_2D | gl::SAMPLER_CUBE);
        if sampler && values.iter().any(|v| *v >= gl::LIMIT_UNITS) {
            return Err(gl::INVALID_VALUE);
        }
        let from = u.first + (element * u.slots) as usize;
        let to = u.first + (u.count * u.slots) as usize;
        for (to, v) in self
            .values
            .get_mut(from..to)
            .unwrap_or_default()
            .iter_mut()
            .zip(values)
        {
            *to = match want {
                Some(_) => *v,
                None if base == Base::Float => u32::from(f32::from_bits(*v) != 0.0) * u32::MAX,
                None => u32::from(*v != 0) * u32::MAX,
            };
        }
        Ok(())
    }

    /// The registers of one shader that hold uniforms, with their values.
    pub(crate) fn preset(&self, vertex: bool) -> Vec<(R, u32)> {
        let mut out = Vec::new();
        for u in &self.uniforms {
            let Some(reg) = (if vertex { u.vertex } else { u.fragment }) else {
                continue;
            };
            let n = (u.slots * u.count) as usize;
            let values = self.values.get(u.first..u.first + n).unwrap_or_default();
            for (i, v) in values.iter().enumerate() {
                out.push((reg + i as R, *v));
            }
        }
        out
    }
}
