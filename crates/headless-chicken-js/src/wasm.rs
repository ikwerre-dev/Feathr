//! WebAssembly, by turning functions into JavaScript.
//!
//! QuickJS has no WebAssembly. A module is checked and described here;
//! `wasm.js` makes instances of it and asks for the JavaScript of a function
//! the first time it is called. The result runs like any script of the page,
//! under the same limits, and its memory is an ordinary `ArrayBuffer` that
//! scripts can share without copying.
//!
//! Values: `i32` is a number from -2^31, `i64` a BigInt from -2^63, `f32`
//! and `f64` are numbers. Expressions are put together as far as they can
//! be; `s0`, `s1` and so on hold the operand stack where they cannot.

use std::fmt::Write;
use std::ops::Range;

use serde_json::{Value, json};
use wasmparser::{
    BinaryReader, BlockType, ConstExpr, DataKind, ElementItems, ElementKind, ExternalKind,
    FuncType, FunctionBody, MemArg, Operator, Parser, Payload, RefType, TableInit, TypeRef,
    ValType, Validator, WasmFeatures,
};

/// The largest JavaScript for one function.
const MAX_SOURCE: usize = 16 << 20;

/// How deep one expression may nest before it is put into a variable.
const MAX_DEPTH: usize = 24;

/// A module that was found to be valid.
pub(crate) struct Module {
    bytes: Vec<u8>,
    types: Vec<FuncType>,
    /// The type of each function, imported ones first.
    functions: Vec<u32>,
    imported: usize,
    bodies: Vec<Range<usize>>,
    data: Vec<Range<usize>>,
    /// Result types of globals are not needed, only how many there are.
    custom: Vec<(String, Range<usize>)>,
}

fn features() -> WasmFeatures {
    // Without SIMD and threads, which pages test for with `validate`. Lanes in
    // JavaScript take longer than the plain code pages then use instead.
    WasmFeatures::WASM2.difference(WasmFeatures::SIMD) | WasmFeatures::EXTENDED_CONST
}

/// A letter for each type of value.
fn letter(ty: ValType) -> char {
    match ty {
        ValType::I32 => 'i',
        ValType::I64 => 'I',
        ValType::F32 => 'f',
        ValType::F64 => 'd',
        ValType::Ref(ty) => reference(ty),
        ValType::V128 => 'v',
    }
}

fn reference(ty: RefType) -> char {
    if ty.is_extern_ref() { 'x' } else { 'c' }
}

/// Parameters and results, such as `ii:I`.
fn signature(ty: &FuncType) -> String {
    let mut text: String = ty.params().iter().map(|&ty| letter(ty)).collect();
    text.push(':');
    text.extend(ty.results().iter().map(|&ty| letter(ty)));
    text
}

fn number(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value.is_infinite() {
        if value > 0.0 {
            "Infinity"
        } else {
            "(-Infinity)"
        }
        .into()
    } else if value.is_sign_negative() {
        format!("({value:?})")
    } else {
        format!("{value:?}")
    }
}

fn int(value: i32) -> String {
    if value < 0 {
        format!("({value})")
    } else {
        value.to_string()
    }
}

fn long(value: i64) -> String {
    if value < 0 {
        format!("({value}n)")
    } else {
        format!("{value}n")
    }
}

/// A constant expression as JavaScript.
fn constant(expr: &ConstExpr<'_>) -> Result<String, String> {
    let mut stack: Vec<String> = Vec::new();
    for op in expr.get_operators_reader() {
        let op = op.map_err(|e| e.to_string())?;
        let mut two = |make: fn(&str, &str) -> String| {
            let (b, a) = (stack.pop(), stack.pop());
            make(&a.unwrap_or_default(), &b.unwrap_or_default())
        };
        let code = match op {
            Operator::I32Const { value } => int(value),
            Operator::I64Const { value } => long(value),
            Operator::F32Const { value } => number(f32::from_bits(value.bits()).into()),
            Operator::F64Const { value } => number(f64::from_bits(value.bits())),
            Operator::GlobalGet { global_index } => format!("g[{global_index}].v"),
            Operator::RefFunc { function_index } => format!("f[{function_index}]"),
            Operator::RefNull { .. } => "null".into(),
            Operator::I32Add => two(|a, b| format!("({a}+{b}|0)")),
            Operator::I32Sub => two(|a, b| format!("({a}-{b}|0)")),
            Operator::I32Mul => two(|a, b| format!("I({a},{b})")),
            Operator::I64Add => two(|a, b| format!("W(64,{a}+{b})")),
            Operator::I64Sub => two(|a, b| format!("W(64,{a}-{b})")),
            Operator::I64Mul => two(|a, b| format!("W(64,{a}*{b})")),
            Operator::End => break,
            _ => return Err("unsupported constant".into()),
        };
        stack.push(code);
    }
    Ok(stack.pop().unwrap_or_else(|| "0".into()))
}

fn span(range: Range<u64>) -> Range<usize> {
    range.start as usize..range.end as usize
}

impl Module {
    /// Whether these are the bytes of a module that can run here.
    pub(crate) fn check(bytes: &[u8]) -> Result<(), String> {
        Validator::new_with_features(features())
            .validate_all(bytes)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Reads a module. The second value describes it for `wasm.js`.
    pub(crate) fn read(bytes: Vec<u8>) -> Result<(Self, Value), String> {
        Self::check(&bytes)?;
        let mut module = Self {
            bytes: Vec::new(),
            types: Vec::new(),
            functions: Vec::new(),
            imported: 0,
            bodies: Vec::new(),
            data: Vec::new(),
            custom: Vec::new(),
        };
        let about = module.describe(&bytes)?;
        module.bytes = bytes;
        Ok((module, about))
    }

    fn describe(&mut self, bytes: &[u8]) -> Result<Value, String> {
        let text = |e: wasmparser::BinaryReaderError| e.to_string();
        let (mut imports, mut exports) = (Vec::new(), Vec::new());
        let (mut tables, mut memories, mut globals) = (Vec::new(), Vec::new(), Vec::new());
        let (mut elements, mut data) = (Vec::new(), Vec::new());
        let mut start = Value::Null;
        for payload in Parser::new(0).parse_all(bytes) {
            match payload.map_err(text)? {
                Payload::TypeSection(section) => {
                    for ty in section.into_iter_err_on_gc_types() {
                        self.types.push(ty.map_err(text)?);
                    }
                }
                Payload::ImportSection(section) => {
                    for import in section.into_imports() {
                        let import = import.map_err(text)?;
                        let (kind, about) = match import.ty {
                            TypeRef::Func(ty) => {
                                self.functions.push(ty);
                                self.imported += 1;
                                ("function", json!(self.signature(ty)))
                            }
                            TypeRef::Table(ty) => (
                                "table",
                                json!({
                                    "min": ty.initial,
                                    "max": ty.maximum,
                                    "type": reference(ty.element_type).to_string(),
                                }),
                            ),
                            TypeRef::Memory(ty) => {
                                ("memory", json!({"min": ty.initial, "max": ty.maximum}))
                            }
                            TypeRef::Global(ty) => (
                                "global",
                                json!({
                                    "type": letter(ty.content_type).to_string(),
                                    "mutable": ty.mutable,
                                }),
                            ),
                            _ => return Err("unsupported import".into()),
                        };
                        imports.push(json!({
                            "module": import.module, "name": import.name, "kind": kind, "about": about,
                        }));
                    }
                }
                Payload::FunctionSection(section) => {
                    for ty in section {
                        self.functions.push(ty.map_err(text)?);
                    }
                }
                Payload::TableSection(section) => {
                    for table in section {
                        let table = table.map_err(text)?;
                        let init = match &table.init {
                            TableInit::RefNull => "null".into(),
                            TableInit::Expr(expr) => constant(expr)?,
                        };
                        tables.push(json!({
                            "min": table.ty.initial,
                            "max": table.ty.maximum,
                            "type": reference(table.ty.element_type).to_string(),
                            "init": init,
                        }));
                    }
                }
                Payload::MemorySection(section) => {
                    for memory in section {
                        let memory = memory.map_err(text)?;
                        memories.push(json!({"min": memory.initial, "max": memory.maximum}));
                    }
                }
                Payload::GlobalSection(section) => {
                    for global in section {
                        let global = global.map_err(text)?;
                        globals.push(json!({
                            "type": letter(global.ty.content_type).to_string(),
                            "mutable": global.ty.mutable,
                            "init": constant(&global.init_expr)?,
                        }));
                    }
                }
                Payload::ExportSection(section) => {
                    for export in section {
                        let export = export.map_err(text)?;
                        let kind = match export.kind {
                            ExternalKind::Func | ExternalKind::FuncExact => "function",
                            ExternalKind::Table => "table",
                            ExternalKind::Memory => "memory",
                            ExternalKind::Global => "global",
                            ExternalKind::Tag => return Err("unsupported export".into()),
                        };
                        exports.push(
                            json!({"name": export.name, "kind": kind, "index": export.index}),
                        );
                    }
                }
                Payload::StartSection { func, .. } => start = json!(func),
                Payload::ElementSection(section) => {
                    for element in section {
                        let element = element.map_err(text)?;
                        let (mode, table, offset) = match &element.kind {
                            ElementKind::Passive => (1, 0, None),
                            ElementKind::Declared => (2, 0, None),
                            ElementKind::Active {
                                table_index,
                                offset_expr,
                            } => (0, table_index.unwrap_or(0), Some(constant(offset_expr)?)),
                        };
                        let mut items = Vec::new();
                        match element.items {
                            ElementItems::Functions(list) => {
                                for index in list {
                                    items.push(json!(index.map_err(text)?));
                                }
                            }
                            ElementItems::Expressions(_, list) => {
                                for expr in list {
                                    items.push(json!(constant(&expr.map_err(text)?)?));
                                }
                            }
                        }
                        elements.push(
                            json!({"mode": mode, "table": table, "offset": offset, "items": items}),
                        );
                    }
                }
                Payload::DataSection(section) => {
                    for part in section {
                        let part = part.map_err(text)?;
                        let offset = match &part.kind {
                            DataKind::Passive => None,
                            DataKind::Active { offset_expr, .. } => Some(constant(offset_expr)?),
                        };
                        // The contents are at the end of the range.
                        let end = part.range.end as usize;
                        self.data.push(end - part.data.len()..end);
                        data.push(json!({"offset": offset}));
                    }
                }
                Payload::CodeSectionEntry(body) => self.bodies.push(span(body.range())),
                Payload::CustomSection(section) => {
                    let end = section.range().end as usize;
                    self.custom
                        .push((section.name().to_owned(), end - section.data().len()..end));
                }
                _ => {}
            }
        }
        let functions: Vec<String> = self
            .functions
            .iter()
            .skip(self.imported)
            .map(|&ty| self.signature(ty))
            .collect();
        Ok(json!({
            "imports": imports, "exports": exports, "functions": functions,
            "tables": tables, "memories": memories, "globals": globals,
            "elements": elements, "data": data, "start": start,
        }))
    }

    fn signature(&self, ty: u32) -> String {
        self.types
            .get(ty as usize)
            .map(signature)
            .unwrap_or_default()
    }

    /// The contents of a data segment.
    pub(crate) fn data(&self, index: usize) -> &[u8] {
        let range = self.data.get(index).cloned().unwrap_or_default();
        self.bytes.get(range).unwrap_or_default()
    }

    /// The contents of the custom sections with a name.
    pub(crate) fn custom(&self, name: &str) -> Vec<&[u8]> {
        self.custom
            .iter()
            .filter(|(n, _)| n == name)
            .filter_map(|(_, range)| self.bytes.get(range.clone()))
            .collect()
    }

    pub(crate) fn size(&self) -> usize {
        self.bytes.len()
    }

    /// The JavaScript of a function that is not imported.
    pub(crate) fn code(&self, index: usize) -> Result<String, String> {
        let body = self
            .bodies
            .get(index)
            .and_then(|range| self.bytes.get(range.clone()))
            .ok_or("no such function")?;
        let ty = self
            .functions
            .get(self.imported + index)
            .and_then(|&ty| self.types.get(ty as usize))
            .ok_or("no such type")?;
        let body = FunctionBody::new(BinaryReader::new(body, 0));
        Writer::new(self, ty)
            .write(&body)
            .map_err(|e| format!("function {index}: {e}"))
    }
}

/// A value on the operand stack.
#[derive(Default)]
struct Entry {
    code: String,
    /// The value as a condition, where it is one.
    truth: Option<String>,
    /// Local variables it reads.
    locals: Vec<u32>,
    /// Whether it reads memory, globals or tables.
    reads: bool,
    depth: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Function,
    Block,
    Loop,
    If,
}

struct Frame {
    kind: Kind,
    label: usize,
    height: usize,
    params: usize,
    results: usize,
}

struct Writer<'m> {
    module: &'m Module,
    ty: &'m FuncType,
    out: String,
    stack: Vec<Entry>,
    frames: Vec<Frame>,
    labels: usize,
    slots: usize,
    /// Blocks inside code that never runs, which is left out.
    dead: Option<usize>,
}

impl<'m> Writer<'m> {
    fn new(module: &'m Module, ty: &'m FuncType) -> Self {
        Self {
            module,
            ty,
            out: String::new(),
            stack: Vec::new(),
            frames: vec![Frame {
                kind: Kind::Function,
                label: 0,
                height: 0,
                params: 0,
                results: ty.results().len(),
            }],
            labels: 0,
            slots: 0,
            dead: None,
        }
    }

    fn write(mut self, body: &FunctionBody<'_>) -> Result<String, String> {
        let text = |e: wasmparser::BinaryReaderError| e.to_string();
        let mut head = String::from("(function(");
        let params = self.ty.params().len();
        for i in 0..params {
            if i > 0 {
                head.push(',');
            }
            let _ = write!(head, "l{i}");
        }
        head.push_str("){");
        let mut next = params;
        for group in body.get_locals_reader().map_err(text)? {
            let (count, ty) = group.map_err(text)?;
            let zero = match ty {
                ValType::I64 => "0n",
                ValType::Ref(_) => "null",
                _ => "0",
            };
            for _ in 0..count {
                let _ = write!(head, "let l{next}={zero};");
                next += 1;
            }
        }
        for op in body.get_operators_reader().map_err(text)? {
            self.operator(op.map_err(text)?)?;
            if self.out.len() > MAX_SOURCE {
                return Err("too large".into());
            }
        }
        if self.slots > 0 {
            head.push_str("let s0");
            for i in 1..self.slots {
                let _ = write!(head, ",s{i}");
            }
            head.push(';');
        }
        head.push_str(&self.out);
        head.push_str("})");
        Ok(head)
    }

    fn pop(&mut self) -> Entry {
        self.stack.pop().unwrap_or_default()
    }

    /// A value of its own that depends on nothing that changes.
    fn push_plain(&mut self, code: String) {
        self.stack.push(Entry {
            code,
            ..Entry::default()
        });
    }

    /// Pushes a value made from others.
    fn push_from(&mut self, code: String, truth: bool, parts: Vec<Entry>, reads: bool) {
        let mut entry = Entry {
            reads,
            ..Entry::default()
        };
        for part in parts {
            entry.reads |= part.reads;
            entry.depth = entry.depth.max(part.depth);
            entry.locals.extend(part.locals);
        }
        entry.depth += 1;
        entry.locals.sort_unstable();
        entry.locals.dedup();
        if truth {
            // In brackets, as `a++(b)` would mean something else.
            entry.code = format!("(+({code}))");
            entry.truth = Some(code);
        } else {
            entry.code = code;
        }
        let deep = entry.depth > MAX_DEPTH;
        self.stack.push(entry);
        if deep {
            self.flush();
        }
    }

    fn slot(&mut self, index: usize) -> String {
        self.slots = self.slots.max(index + 1);
        format!("s{index}")
    }

    fn push_slot(&mut self) {
        let slot = self.slot(self.stack.len());
        self.push_plain(slot);
    }

    /// Puts every value into its variable. From the bottom up, as a value
    /// only uses variables of its own position and above.
    fn flush(&mut self) {
        for i in 0..self.stack.len() {
            let slot = self.slot(i);
            let entry = std::mem::take(&mut self.stack[i]);
            if entry.code != slot {
                let _ = write!(self.out, "{slot}={};", entry.code);
            }
            self.stack[i].code = slot;
        }
    }

    /// Before something changes memory, globals or tables.
    fn before_effect(&mut self) {
        if self.stack.iter().any(|entry| entry.reads) {
            self.flush();
        }
    }

    fn condition(&mut self) -> String {
        let entry = self.pop();
        entry.truth.unwrap_or(entry.code)
    }

    fn unary(&mut self, make: impl FnOnce(&str) -> String) {
        let a = self.pop();
        let code = make(&a.code);
        self.push_from(code, false, vec![a], false);
    }

    fn binary(&mut self, make: impl FnOnce(&str, &str) -> String) {
        let (b, a) = (self.pop(), self.pop());
        let code = make(&a.code, &b.code);
        self.push_from(code, false, vec![a, b], false);
    }

    fn compare(&mut self, make: impl FnOnce(&str, &str) -> String) {
        let (b, a) = (self.pop(), self.pop());
        let code = make(&a.code, &b.code);
        self.push_from(code, true, vec![a, b], false);
    }

    fn address(address: &str, at: MemArg) -> String {
        if at.offset == 0 {
            format!("{address}>>>0")
        } else {
            format!("({address}>>>0)+{}", at.offset)
        }
    }

    fn load(&mut self, at: MemArg, get: &str, wrap: impl FnOnce(String) -> String) {
        let a = self.pop();
        let end = if get.ends_with('8') { "" } else { ",true" };
        let code = wrap(format!("m.V.get{get}({}{end})", Self::address(&a.code, at)));
        self.push_from(code, false, vec![a], true);
    }

    fn store(&mut self, at: MemArg, set: &str, wrap: impl FnOnce(&str) -> String) {
        let (v, a) = (self.pop(), self.pop());
        self.before_effect();
        let end = if set.ends_with('8') { "" } else { ",true" };
        let _ = write!(
            self.out,
            "m.V.set{set}({},{}{end});",
            Self::address(&a.code, at),
            wrap(&v.code)
        );
    }

    /// A call of a helper that changes something: takes `count` values.
    fn effect(&mut self, count: usize, make: impl FnOnce(&[Entry]) -> String) {
        let args = self.stack.split_off(self.stack.len().saturating_sub(count));
        self.before_effect();
        let code = make(&args);
        self.out.push_str(&code);
        self.out.push(';');
    }

    /// The same with a result, which a script may have changed by the time
    /// it is used.
    fn effect_with(&mut self, count: usize, make: impl FnOnce(&[Entry]) -> String) {
        let args = self.stack.split_off(self.stack.len().saturating_sub(count));
        self.flush();
        let code = make(&args);
        let slot = self.slot(self.stack.len());
        let _ = write!(self.out, "{slot}={code};");
        self.push_plain(slot);
    }

    fn call(&mut self, target: impl FnOnce(&mut Self) -> String, ty: u32) -> Result<(), String> {
        let ty = self.module.types.get(ty as usize).ok_or("no such type")?;
        let target = target(self);
        let args = self
            .stack
            .split_off(self.stack.len().saturating_sub(ty.params().len()));
        let results = ty.results().len();
        if results > 0 {
            self.flush();
        } else {
            self.before_effect();
        }
        let args: Vec<_> = args.into_iter().map(|a| a.code).collect();
        let call = format!("{target}.c({})", args.join(","));
        let base = self.stack.len();
        match results {
            0 => {
                let _ = write!(self.out, "{call};");
            }
            1 => {
                let slot = self.slot(base);
                let _ = write!(self.out, "{slot}={call};");
            }
            _ => {
                let _ = write!(self.out, "{{const r={call};");
                for i in 0..results {
                    let slot = self.slot(base + i);
                    let _ = write!(self.out, "{slot}=r[{i}];");
                }
                self.out.push('}');
            }
        }
        for _ in 0..results {
            self.push_slot();
        }
        Ok(())
    }

    fn block(&mut self, kind: Kind, ty: BlockType) -> Result<(), String> {
        let (params, results) = match ty {
            BlockType::Empty => (0, 0),
            BlockType::Type(_) => (0, 1),
            BlockType::FuncType(ty) => {
                let ty = self.module.types.get(ty as usize).ok_or("no such type")?;
                (ty.params().len(), ty.results().len())
            }
        };
        let condition = (kind == Kind::If).then(|| self.condition());
        self.flush();
        self.labels += 1;
        let label = self.labels;
        let _ = match condition {
            Some(condition) => write!(self.out, "L{label}:if({condition}){{"),
            None if kind == Kind::Loop => write!(self.out, "L{label}:for(;;){{"),
            None => write!(self.out, "L{label}:{{"),
        };
        self.frames.push(Frame {
            kind,
            label,
            height: self.stack.len().saturating_sub(params),
            params,
            results,
        });
        Ok(())
    }

    /// The jump out of `depth` blocks, or to the start of a loop. Values it
    /// takes along must be in their variables.
    fn jump(&mut self, depth: u32) -> Result<String, String> {
        let at = self
            .frames
            .len()
            .checked_sub(1 + depth as usize)
            .ok_or("no such block")?;
        let frame = &self.frames[at];
        if frame.kind == Kind::Function {
            return Ok(self.leave());
        }
        let count = if frame.kind == Kind::Loop {
            frame.params
        } else {
            frame.results
        };
        let word = if frame.kind == Kind::Loop {
            "continue"
        } else {
            "break"
        };
        let mut code = String::new();
        let (label, height) = (frame.label, frame.height);
        let from = self.stack.len().saturating_sub(count);
        if from != height {
            for i in 0..count {
                self.slot(height + i);
                let _ = write!(code, "s{}=s{};", height + i, from + i);
            }
        }
        let _ = write!(code, "{word} L{label};");
        Ok(code)
    }

    /// How many values a jump takes along.
    fn taken(&self, depth: u32) -> usize {
        let at = self.frames.len().saturating_sub(1 + depth as usize);
        self.frames.get(at).map_or(0, |frame| match frame.kind {
            Kind::Loop => frame.params,
            _ => frame.results,
        })
    }

    /// Returns from the function.
    fn leave(&self) -> String {
        let count = self.ty.results().len();
        let from = self.stack.len().saturating_sub(count);
        let values: Vec<_> = self.stack[from..].iter().map(|v| v.code.as_str()).collect();
        match count {
            0 => "return;".into(),
            1 => format!("return {};", values.join("")),
            _ => format!("return[{}];", values.join(",")),
        }
    }

    fn end(&mut self) {
        let alive = self.dead.take().is_none();
        let Some(frame) = self.frames.pop() else {
            return;
        };
        if frame.kind == Kind::Function {
            if alive {
                let leave = self.leave();
                self.out.push_str(&leave);
            }
            return;
        }
        if alive {
            self.flush();
            if frame.kind == Kind::Loop {
                let _ = write!(self.out, "break L{};", frame.label);
            }
        }
        self.out.push('}');
        self.stack.truncate(frame.height);
        for _ in 0..frame.results {
            self.push_slot();
        }
    }

    /// Everything until the end of this block is never reached.
    fn cut(&mut self) {
        self.dead = Some(0);
    }

    #[allow(clippy::too_many_lines)]
    fn operator(&mut self, op: Operator<'_>) -> Result<(), String> {
        use Operator as O;
        if let Some(inner) = self.dead {
            match op {
                O::Block { .. } | O::Loop { .. } | O::If { .. } => self.dead = Some(inner + 1),
                O::End if inner > 0 => self.dead = Some(inner - 1),
                O::Else if inner == 0 => {}
                O::End => {}
                _ => return Ok(()),
            }
            if inner > 0 || !matches!(op, O::End | O::Else) {
                return Ok(());
            }
        }
        match op {
            O::Nop => {}
            O::Unreachable => {
                self.out.push_str("h.trap(\"unreachable\");");
                self.cut();
            }
            O::Block { blockty } => self.block(Kind::Block, blockty)?,
            O::Loop { blockty } => self.block(Kind::Loop, blockty)?,
            O::If { blockty } => self.block(Kind::If, blockty)?,
            O::Else => {
                if self.dead.take().is_none() {
                    self.flush();
                }
                self.out.push_str("}else{");
                let frame = self.frames.last().ok_or("no block")?;
                let (height, params) = (frame.height, frame.params);
                self.stack.truncate(height);
                for _ in 0..params {
                    self.push_slot();
                }
            }
            O::End => self.end(),
            O::Br { relative_depth } => {
                self.flush();
                let jump = self.jump(relative_depth)?;
                self.out.push_str(&jump);
                self.cut();
            }
            O::BrIf { relative_depth } => {
                let condition = self.condition();
                if self.taken(relative_depth) > 0 {
                    self.flush();
                }
                let jump = self.jump(relative_depth)?;
                let _ = write!(self.out, "if({condition}){{{jump}}}");
            }
            O::BrTable { targets } => {
                let index = self.pop().code;
                self.flush();
                let _ = write!(self.out, "switch({index}){{");
                for (i, target) in targets.targets().enumerate() {
                    let jump = self.jump(target.map_err(|e| e.to_string())?)?;
                    let _ = write!(self.out, "case {i}:{jump}");
                }
                let jump = self.jump(targets.default())?;
                let _ = write!(self.out, "default:{jump}}}");
                self.cut();
            }
            O::Return => {
                let leave = self.leave();
                self.out.push_str(&leave);
                self.cut();
            }
            O::Call { function_index } => {
                let ty = *self
                    .module
                    .functions
                    .get(function_index as usize)
                    .ok_or("no such function")?;
                self.call(|_| format!("f[{function_index}]"), ty)?;
            }
            O::CallIndirect {
                type_index,
                table_index,
            } => {
                let signature = self.module.signature(type_index);
                self.call(
                    |w| {
                        let index = w.pop().code;
                        format!("h.at(t[{table_index}],{index},\"{signature}\")")
                    },
                    type_index,
                )?;
            }
            O::Drop => {
                self.pop();
            }
            O::Select | O::TypedSelect { .. } => {
                let condition = self.pop();
                let (b, a) = (self.pop(), self.pop());
                let test = condition.truth.as_deref().unwrap_or(&condition.code);
                let code = format!("({test}?{}:{})", a.code, b.code);
                self.push_from(code, false, vec![a, b, condition], false);
            }
            O::LocalGet { local_index } => self.stack.push(Entry {
                code: format!("l{local_index}"),
                locals: vec![local_index],
                ..Entry::default()
            }),
            O::LocalSet { local_index } | O::LocalTee { local_index } => {
                let value = self.pop();
                if self.stack.iter().any(|e| e.locals.contains(&local_index)) {
                    self.flush();
                }
                let name = format!("l{local_index}");
                if value.code != name {
                    let _ = write!(self.out, "{name}={};", value.code);
                }
                if matches!(op, O::LocalTee { .. }) {
                    self.stack.push(Entry {
                        code: name,
                        locals: vec![local_index],
                        ..Entry::default()
                    });
                }
            }
            O::GlobalGet { global_index } => {
                self.push_from(format!("g[{global_index}].v"), false, Vec::new(), true);
            }
            O::GlobalSet { global_index } => {
                self.effect(1, |v| format!("g[{global_index}].v={}", v[0].code));
            }

            O::I32Load { memarg } => self.load(memarg, "Int32", |v| v),
            O::I32Load8S { memarg } => self.load(memarg, "Int8", |v| v),
            O::I32Load8U { memarg } => self.load(memarg, "Uint8", |v| v),
            O::I32Load16S { memarg } => self.load(memarg, "Int16", |v| v),
            O::I32Load16U { memarg } => self.load(memarg, "Uint16", |v| v),
            O::I64Load { memarg } => self.load(memarg, "BigInt64", |v| v),
            O::I64Load8S { memarg } => self.load(memarg, "Int8", big),
            O::I64Load8U { memarg } => self.load(memarg, "Uint8", big),
            O::I64Load16S { memarg } => self.load(memarg, "Int16", big),
            O::I64Load16U { memarg } => self.load(memarg, "Uint16", big),
            O::I64Load32S { memarg } => self.load(memarg, "Int32", big),
            O::I64Load32U { memarg } => self.load(memarg, "Uint32", big),
            O::F32Load { memarg } => self.load(memarg, "Float32", |v| v),
            O::F64Load { memarg } => self.load(memarg, "Float64", |v| v),
            O::I32Store { memarg } => self.store(memarg, "Int32", str::to_owned),
            O::I32Store8 { memarg } => self.store(memarg, "Int8", str::to_owned),
            O::I32Store16 { memarg } => self.store(memarg, "Int16", str::to_owned),
            O::I64Store { memarg } => self.store(memarg, "BigInt64", str::to_owned),
            O::I64Store8 { memarg } => self.store(memarg, "Int8", low),
            O::I64Store16 { memarg } => self.store(memarg, "Int16", low),
            O::I64Store32 { memarg } => self.store(memarg, "Int32", low),
            O::F32Store { memarg } => self.store(memarg, "Float32", str::to_owned),
            O::F64Store { memarg } => self.store(memarg, "Float64", str::to_owned),
            O::MemorySize { .. } => self.push_from("m.pages()".into(), false, Vec::new(), true),
            O::MemoryGrow { .. } => self.effect_with(1, |v| format!("m.more({})", v[0].code)),
            O::MemoryFill { .. } => self.effect(3, |v| {
                format!("h.fill(m,{},{},{})", v[0].code, v[1].code, v[2].code)
            }),
            O::MemoryCopy { .. } => self.effect(3, |v| {
                format!("h.copy(m,{},{},{})", v[0].code, v[1].code, v[2].code)
            }),
            O::MemoryInit { data_index, .. } => self.effect(3, |v| {
                format!(
                    "h.init(m,{data_index},{},{},{})",
                    v[0].code, v[1].code, v[2].code
                )
            }),
            O::DataDrop { data_index } => self.effect(0, |_| format!("h.dropData({data_index})")),
            O::ElemDrop { elem_index } => {
                self.effect(0, |_| format!("h.dropElements({elem_index})"));
            }
            O::TableInit { elem_index, table } => self.effect(3, |v| {
                format!(
                    "h.tableInit(t[{table}],{elem_index},{},{},{})",
                    v[0].code, v[1].code, v[2].code
                )
            }),
            O::TableCopy {
                dst_table,
                src_table,
            } => self.effect(3, |v| {
                format!(
                    "h.tableCopy(t[{dst_table}],t[{src_table}],{},{},{})",
                    v[0].code, v[1].code, v[2].code
                )
            }),
            O::TableFill { table } => self.effect(3, |v| {
                format!(
                    "h.tableFill(t[{table}],{},{},{})",
                    v[0].code, v[1].code, v[2].code
                )
            }),
            O::TableGet { table } => {
                self.effect_with(1, |v| format!("h.tableGet(t[{table}],{})", v[0].code));
            }
            O::TableSet { table } => self.effect(2, |v| {
                format!("h.tableSet(t[{table}],{},{})", v[0].code, v[1].code)
            }),
            O::TableSize { table } => {
                self.push_from(format!("t[{table}].e.length"), false, Vec::new(), true);
            }
            O::TableGrow { table } => self.effect_with(2, |v| {
                format!("t[{table}].more({},{})", v[1].code, v[0].code)
            }),
            O::RefNull { .. } => self.push_plain("null".into()),
            O::RefFunc { function_index } => self.push_plain(format!("f[{function_index}]")),
            O::RefIsNull => {
                let a = self.pop();
                self.push_from(format!("{}===null", a.code), true, vec![a], false);
            }

            O::I32Const { value } => self.push_plain(int(value)),
            O::I64Const { value } => self.push_plain(long(value)),
            O::F32Const { value } => {
                self.push_plain(number(f32::from_bits(value.bits()).into()));
            }
            O::F64Const { value } => self.push_plain(number(f64::from_bits(value.bits()))),

            O::I32Eqz => {
                let a = self.pop();
                let code = match &a.truth {
                    Some(truth) => format!("!({truth})"),
                    None => format!("{}===0", a.code),
                };
                self.push_from(code, true, vec![a], false);
            }
            O::I64Eqz => {
                let a = self.pop();
                self.push_from(format!("{}===0n", a.code), true, vec![a], false);
            }
            O::I32Eq | O::I64Eq | O::F32Eq | O::F64Eq => self.compare(|a, b| format!("{a}==={b}")),
            O::I32Ne | O::I64Ne | O::F32Ne | O::F64Ne => self.compare(|a, b| format!("{a}!=={b}")),
            O::I32LtS | O::I64LtS | O::F32Lt | O::F64Lt => {
                self.compare(|a, b| format!("{a}<{b}"));
            }
            O::I32GtS | O::I64GtS | O::F32Gt | O::F64Gt => {
                self.compare(|a, b| format!("{a}>{b}"));
            }
            O::I32LeS | O::I64LeS | O::F32Le | O::F64Le => {
                self.compare(|a, b| format!("{a}<={b}"));
            }
            O::I32GeS | O::I64GeS | O::F32Ge | O::F64Ge => {
                self.compare(|a, b| format!("{a}>={b}"));
            }
            O::I32LtU => self.compare(|a, b| format!("({a}>>>0)<({b}>>>0)")),
            O::I32GtU => self.compare(|a, b| format!("({a}>>>0)>({b}>>>0)")),
            O::I32LeU => self.compare(|a, b| format!("({a}>>>0)<=({b}>>>0)")),
            O::I32GeU => self.compare(|a, b| format!("({a}>>>0)>=({b}>>>0)")),
            O::I64LtU => self.compare(|a, b| format!("U(64,{a})<U(64,{b})")),
            O::I64GtU => self.compare(|a, b| format!("U(64,{a})>U(64,{b})")),
            O::I64LeU => self.compare(|a, b| format!("U(64,{a})<=U(64,{b})")),
            O::I64GeU => self.compare(|a, b| format!("U(64,{a})>=U(64,{b})")),

            O::I32Clz => self.unary(|a| format!("Z({a})")),
            O::I32Ctz => self.unary(|a| format!("h.ctz({a})")),
            O::I32Popcnt => self.unary(|a| format!("h.pop({a})")),
            O::I32Add => self.binary(|a, b| format!("({a}+{b}|0)")),
            O::I32Sub => self.binary(|a, b| format!("({a}-{b}|0)")),
            O::I32Mul => self.binary(|a, b| format!("I({a},{b})")),
            O::I32DivS => self.binary(|a, b| format!("h.div({a},{b})")),
            O::I32DivU => self.binary(|a, b| format!("h.divU({a}>>>0,{b}>>>0)")),
            O::I32RemS => self.binary(|a, b| format!("h.rem({a},{b})")),
            O::I32RemU => self.binary(|a, b| format!("h.rem({a}>>>0,{b}>>>0)")),
            O::I32And => self.binary(|a, b| format!("({a}&{b})")),
            O::I32Or => self.binary(|a, b| format!("({a}|{b})")),
            O::I32Xor => self.binary(|a, b| format!("({a}^{b})")),
            O::I32Shl => self.binary(|a, b| format!("({a}<<{b})")),
            O::I32ShrS => self.binary(|a, b| format!("({a}>>{b})")),
            O::I32ShrU => self.binary(|a, b| format!("({a}>>>{b}|0)")),
            O::I32Rotl => self.binary(|a, b| format!("h.rotl({a},{b})")),
            O::I32Rotr => self.binary(|a, b| format!("h.rotl({a},-{b})")),

            O::I64Clz => self.unary(|a| format!("h.clz64({a})")),
            O::I64Ctz => self.unary(|a| format!("h.ctz64({a})")),
            O::I64Popcnt => self.unary(|a| format!("h.pop64({a})")),
            O::I64Add => self.binary(|a, b| format!("W(64,{a}+{b})")),
            O::I64Sub => self.binary(|a, b| format!("W(64,{a}-{b})")),
            O::I64Mul => self.binary(|a, b| format!("W(64,{a}*{b})")),
            O::I64DivS => self.binary(|a, b| format!("h.div64({a},{b})")),
            O::I64DivU => self.binary(|a, b| format!("h.div64u(U(64,{a}),U(64,{b}))")),
            O::I64RemS => self.binary(|a, b| format!("h.rem64({a},{b})")),
            O::I64RemU => self.binary(|a, b| format!("h.rem64(U(64,{a}),U(64,{b}))")),
            O::I64And => self.binary(|a, b| format!("({a}&{b})")),
            O::I64Or => self.binary(|a, b| format!("({a}|{b})")),
            O::I64Xor => self.binary(|a, b| format!("({a}^{b})")),
            O::I64Shl => self.binary(|a, b| format!("W(64,{a}<<({b}&63n))")),
            O::I64ShrS => self.binary(|a, b| format!("({a}>>({b}&63n))")),
            O::I64ShrU => self.binary(|a, b| format!("W(64,U(64,{a})>>({b}&63n))")),
            O::I64Rotl => self.binary(|a, b| format!("h.rotl64({a},{b}&63n)")),
            O::I64Rotr => self.binary(|a, b| format!("h.rotl64({a},-{b}&63n)")),

            O::F32Abs | O::F64Abs => self.unary(|a| format!("h.abs({a})")),
            O::F32Neg | O::F64Neg => self.unary(|a| format!("(-{a})")),
            O::F32Ceil | O::F64Ceil => self.unary(|a| format!("h.ceil({a})")),
            O::F32Floor | O::F64Floor => self.unary(|a| format!("h.floor({a})")),
            O::F32Trunc | O::F64Trunc => self.unary(|a| format!("h.trunc({a})")),
            O::F32Nearest | O::F64Nearest => self.unary(|a| format!("h.near({a})")),
            O::F32Sqrt => self.unary(|a| format!("F(h.sqrt({a}))")),
            O::F64Sqrt => self.unary(|a| format!("h.sqrt({a})")),
            O::F32Add => self.binary(|a, b| format!("F({a}+{b})")),
            O::F32Sub => self.binary(|a, b| format!("F({a}-{b})")),
            O::F32Mul => self.binary(|a, b| format!("F({a}*{b})")),
            O::F32Div => self.binary(|a, b| format!("F({a}/{b})")),
            O::F64Add => self.binary(|a, b| format!("({a}+{b})")),
            O::F64Sub => self.binary(|a, b| format!("({a}-{b})")),
            O::F64Mul => self.binary(|a, b| format!("({a}*{b})")),
            O::F64Div => self.binary(|a, b| format!("({a}/{b})")),
            O::F32Min | O::F64Min => self.binary(|a, b| format!("h.min({a},{b})")),
            O::F32Max | O::F64Max => self.binary(|a, b| format!("h.max({a},{b})")),
            O::F32Copysign | O::F64Copysign => self.binary(|a, b| format!("h.sign({a},{b})")),

            O::I32WrapI64 => self.unary(low),
            O::I64ExtendI32S => self.unary(|a| format!("B({a})")),
            O::I64ExtendI32U => self.unary(|a| format!("B({a}>>>0)")),
            O::I32Extend8S => self.unary(|a| format!("({a}<<24>>24)")),
            O::I32Extend16S => self.unary(|a| format!("({a}<<16>>16)")),
            O::I64Extend8S => self.unary(|a| format!("W(8,{a})")),
            O::I64Extend16S => self.unary(|a| format!("W(16,{a})")),
            O::I64Extend32S => self.unary(|a| format!("W(32,{a})")),
            O::I32TruncF32S | O::I32TruncF64S => self.unary(|a| format!("h.toI({a})")),
            O::I32TruncF32U | O::I32TruncF64U => self.unary(|a| format!("h.toU({a})")),
            O::I64TruncF32S | O::I64TruncF64S => self.unary(|a| format!("h.toL({a})")),
            O::I64TruncF32U | O::I64TruncF64U => self.unary(|a| format!("h.toUL({a})")),
            O::I32TruncSatF32S | O::I32TruncSatF64S => {
                self.unary(|a| format!("h.satI({a})"));
            }
            O::I32TruncSatF32U | O::I32TruncSatF64U => {
                self.unary(|a| format!("h.satU({a})"));
            }
            O::I64TruncSatF32S | O::I64TruncSatF64S => {
                self.unary(|a| format!("h.satL({a})"));
            }
            O::I64TruncSatF32U | O::I64TruncSatF64U => {
                self.unary(|a| format!("h.satUL({a})"));
            }
            O::F32ConvertI32S => self.unary(|a| format!("F({a})")),
            O::F32ConvertI32U => self.unary(|a| format!("F({a}>>>0)")),
            O::F32ConvertI64S => self.unary(|a| format!("h.toF({a})")),
            O::F32ConvertI64U => self.unary(|a| format!("h.toF(U(64,{a}))")),
            O::F64ConvertI32S | O::F64PromoteF32 => {}
            O::F64ConvertI32U => self.unary(|a| format!("({a}>>>0)")),
            O::F64ConvertI64S => self.unary(|a| format!("N({a})")),
            O::F64ConvertI64U => self.unary(|a| format!("N(U(64,{a}))")),
            O::F32DemoteF64 => self.unary(|a| format!("F({a})")),
            O::I32ReinterpretF32 => self.unary(|a| format!("h.bitsF({a})")),
            O::I64ReinterpretF64 => self.unary(|a| format!("h.bitsD({a})")),
            O::F32ReinterpretI32 => self.unary(|a| format!("h.fromI({a})")),
            O::F64ReinterpretI64 => self.unary(|a| format!("h.fromL({a})")),
            other => return Err(format!("unsupported instruction {other:?}")),
        }
        Ok(())
    }
}

fn big(value: String) -> String {
    format!("B({value})")
}

fn low(value: &str) -> String {
    format!("N(W(32,{value}))")
}
