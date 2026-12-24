//! Headless Chicken's HTML tokenizer.
//!
//! A byte-oriented implementation of the tokenization stage of the HTML
//! standard (<https://html.spec.whatwg.org/#tokenization>). It feeds
//! html5ever's tree builder, which stays responsible for tree construction.
//!
//! The whole input is available up front, so the tokenizer looks ahead
//! freely and copies runs of ordinary bytes with `memchr` scans instead of
//! stepping one character at a time. Every delimiter it looks for is ASCII,
//! so slicing the input at a delimiter always lands on a UTF-8 boundary.

use std::borrow::Cow;

use html5ever::data::{C1_REPLACEMENTS, NAMED_ENTITIES};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::{RawKind, State as HtmlState};
use html5ever::tokenizer::{Doctype, Tag, TagKind, Token, TokenSink, TokenSinkResult};
use html5ever::{Attribute, LocalName, QualName, ns};

const REPLACEMENT: char = '\u{fffd}';

/// The state tokenization starts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
}

impl Start {
    /// Maps the state html5ever's tree builder asks for when parsing a
    /// fragment.
    pub(crate) fn from_html5ever(state: HtmlState) -> Self {
        match state {
            HtmlState::RawData(RawKind::Rcdata) => Self::Rcdata,
            HtmlState::RawData(RawKind::Rawtext) => Self::Rawtext,
            HtmlState::RawData(RawKind::ScriptData) => Self::ScriptData,
            HtmlState::Plaintext => Self::Plaintext,
            _ => Self::Data,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
    TagOpen,
    EndTagOpen,
    TagName,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    AttrValueQuoted(u8),
    AttrValueUnquoted,
    AfterAttrValueQuoted,
    SelfClosingStartTag,
    BogusComment,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentLt,
    CommentLtBang,
    CommentLtBangDash,
    CommentLtBangDashDash,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
    AfterDoctypePublicKeyword,
    BeforeDoctypePublicId,
    DoctypePublicId(u8),
    AfterDoctypePublicId,
    BetweenDoctypeIds,
    AfterDoctypeSystemKeyword,
    BeforeDoctypeSystemId,
    DoctypeSystemId(u8),
    AfterDoctypeSystemId,
    BogusDoctype,
    CdataSection,
    ScriptEscapeStart,
    ScriptEscapeStartDash,
    ScriptEscaped,
    ScriptEscapedDash,
    ScriptEscapedDashDash,
    ScriptDoubleEscapeStart,
    ScriptDoubleEscaped,
    ScriptDoubleEscapedDash,
    ScriptDoubleEscapedDashDash,
    ScriptDoubleEscapedLt,
    ScriptDoubleEscapeEnd,
}

fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0c | b' ')
}

/// Normalizes newlines (CR LF and lone CR become LF) and drops a leading
/// byte order mark.
fn preprocess(input: &str) -> Cow<'_, str> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    if memchr::memchr(b'\r', input.as_bytes()).is_none() {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(i) = rest.find('\r') {
        out.push_str(&rest[..i]);
        out.push('\n');
        rest = &rest[i + 1..];
        if let Some(after) = rest.strip_prefix('\n') {
            rest = after;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Most attributes kept per tag; the rest are ignored. Each one is compared
/// with those before it, so without a limit a single tag could take minutes.
const MAX_ATTRIBUTES: usize = 4096;

/// Tokenizes `input` into `sink`, then signals the end of the document. Ends
/// early once `stop` returns true, which is asked after every tag.
pub(crate) fn tokenize<S: TokenSink>(sink: &S, input: &str, start: Start, stop: impl Fn() -> bool) {
    let input = preprocess(input);
    let mut tokenizer = Tokenizer {
        sink,
        input: &input,
        pos: 0,
        state: match start {
            Start::Data => State::Data,
            Start::Rcdata => State::Rcdata,
            Start::Rawtext => State::Rawtext,
            Start::ScriptData => State::ScriptData,
            Start::Plaintext => State::Plaintext,
        },
        whole: u32::try_from(input.len())
            .is_ok()
            .then(|| StrTendril::from_slice(&input)),
        text: Pending::default(),
        tag_kind: TagKind::StartTag,
        tag_name: String::new(),
        self_closing: false,
        attrs: Vec::new(),
        had_duplicate_attributes: false,
        in_attr: false,
        attr_name: String::new(),
        attr_value: Pending::default(),
        last_start_tag: None,
        comment: String::new(),
        doctype_name: None,
        public_id: None,
        system_id: None,
        force_quirks: false,
        temp: String::new(),
        names: NameCache::default(),
    };
    tokenizer.run(stop);
    sink.end();
}

struct Tokenizer<'a, S: TokenSink> {
    sink: &'a S,
    input: &'a str,
    pos: usize,
    state: State,
    /// The input as one tendril that token data can share.
    whole: Option<StrTendril>,
    text: Pending,
    tag_kind: TagKind,
    tag_name: String,
    self_closing: bool,
    attrs: Vec<Attribute>,
    had_duplicate_attributes: bool,
    in_attr: bool,
    attr_name: String,
    attr_value: Pending,
    last_start_tag: Option<LocalName>,
    comment: String,
    doctype_name: Option<String>,
    public_id: Option<String>,
    system_id: Option<String>,
    force_quirks: bool,
    /// The temporary buffer of the script double-escape states.
    temp: String,
    names: NameCache,
}

/// Recently seen tag and attribute names. Interning a name hashes it and
/// probes the atom table; most names on a page repeat, and a hit here costs
/// a short comparison.
struct NameCache([Option<LocalName>; 64]);

impl Default for NameCache {
    fn default() -> Self {
        Self(std::array::from_fn(|_| None))
    }
}

impl NameCache {
    fn get(&mut self, name: &str) -> LocalName {
        let bytes = name.as_bytes();
        let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
            return LocalName::from(name);
        };
        let slot = (bytes.len() * 7 + usize::from(first) * 3 + usize::from(last)) % self.0.len();
        if let Some(atom) = &self.0[slot]
            && &**atom == name
        {
            return atom.clone();
        }
        let atom = LocalName::from(name);
        self.0[slot] = Some(atom.clone());
        atom
    }
}

/// Character data being collected for a token: a slice of the input while
/// it is contiguous, an owned string once it is not.
#[derive(Default)]
struct Pending {
    owned: String,
    /// Used while `owned` is empty; `start == end` means nothing pending.
    span: (usize, usize),
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.owned.is_empty() && self.span.0 == self.span.1
    }

    fn clear(&mut self) {
        self.owned.clear();
        self.span = (0, 0);
    }

    fn push_span(&mut self, input: &str, start: usize, end: usize) {
        if start == end {
            return;
        }
        if self.owned.is_empty() {
            if self.span.0 == self.span.1 {
                self.span = (start, end);
                return;
            }
            if self.span.1 == start {
                self.span.1 = end;
                return;
            }
            self.materialize(input);
        }
        self.owned.push_str(&input[start..end]);
    }

    fn materialize(&mut self, input: &str) {
        if self.span.0 != self.span.1 {
            self.owned.push_str(&input[self.span.0..self.span.1]);
            self.span = (0, 0);
        }
    }

    fn push_char(&mut self, input: &str, c: char) {
        self.materialize(input);
        self.owned.push(c);
    }

    /// Takes the pending data as a tendril. A slice of the input shares
    /// `whole`'s buffer instead of being copied.
    fn take(&mut self, input: &str, whole: Option<&StrTendril>) -> StrTendril {
        let tendril = if !self.owned.is_empty() {
            StrTendril::from_slice(&self.owned)
        } else {
            let (start, end) = self.span;
            whole
                .and_then(|w| {
                    let offset = u32::try_from(start).ok()?;
                    let len = u32::try_from(end - start).ok()?;
                    w.try_subtendril(offset, len).ok()
                })
                .unwrap_or_else(|| StrTendril::from_slice(&input[start..end]))
        };
        self.clear();
        tendril
    }
}

/// Appends `s` to `buf`, lowercasing ASCII letters.
fn push_lower(buf: &mut String, s: &str) {
    let start = buf.len();
    buf.push_str(s);
    buf[start..].make_ascii_lowercase();
}

impl<S: TokenSink> Tokenizer<'_, S> {
    fn bytes(&self) -> &[u8] {
        self.input.as_bytes()
    }

    /// The end of the run of bytes starting at `pos` for which `stop` is
    /// false. `stop` must hold for every non-ASCII-safe delimiter.
    fn run_until(&self, stop: impl Fn(u8) -> bool) -> usize {
        let bytes = self.bytes();
        let mut end = self.pos;
        while end < bytes.len() && !stop(bytes[end]) {
            end += 1;
        }
        end
    }

    // ---- character data -------------------------------------------------

    fn push_text(&mut self, start: usize, end: usize) {
        self.text.push_span(self.input, start, end);
    }

    fn push_text_char(&mut self, c: char) {
        self.text.push_char(self.input, c);
    }

    fn flush_text(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let chars = self.text.take(self.input, self.whole.as_ref());
        self.send(Token::CharacterTokens(chars));
    }

    /// Sends a token, flushing pending text first.
    fn emit(&mut self, token: Token) -> TokenSinkResult<S::Handle> {
        self.flush_text();
        self.sink.process_token(token, 1)
    }

    fn send(&mut self, token: Token) {
        // Script and encoding results only matter to streaming parsers.
        let _ = self.sink.process_token(token, 1);
    }

    fn emit_null(&mut self) {
        let _ = self.emit(Token::NullCharacterToken);
    }

    // ---- tags -----------------------------------------------------------

    fn new_tag(&mut self, kind: TagKind) {
        self.tag_kind = kind;
        self.tag_name.clear();
        self.self_closing = false;
        self.attrs.clear();
        self.had_duplicate_attributes = false;
        self.in_attr = false;
    }

    fn start_attr(&mut self) {
        self.finish_attr();
        self.in_attr = true;
        self.attr_name.clear();
        self.attr_value.clear();
    }

    fn finish_attr(&mut self) {
        if !self.in_attr {
            return;
        }
        self.in_attr = false;
        if self.attrs.len() >= MAX_ATTRIBUTES {
            return;
        }
        let name = self.names.get(&self.attr_name);
        if self.attrs.iter().any(|a| a.name.local == name) {
            self.had_duplicate_attributes = true;
            return;
        }
        self.attrs.push(Attribute {
            name: QualName::new(None, ns!(), name),
            value: self.attr_value.take(self.input, self.whole.as_ref()),
        });
    }

    fn emit_tag(&mut self) {
        self.finish_attr();
        let name = self.names.get(&self.tag_name);
        if self.tag_kind == TagKind::StartTag {
            self.last_start_tag = Some(name.clone());
        }
        let tag = Tag {
            kind: self.tag_kind,
            name,
            self_closing: self.self_closing,
            attrs: std::mem::take(&mut self.attrs),
            had_duplicate_attributes: self.had_duplicate_attributes,
        };
        self.state = State::Data;
        match self.emit(Token::TagToken(tag)) {
            TokenSinkResult::RawData(RawKind::Rcdata) => self.state = State::Rcdata,
            TokenSinkResult::RawData(RawKind::Rawtext) => self.state = State::Rawtext,
            TokenSinkResult::RawData(RawKind::ScriptData) => self.state = State::ScriptData,
            TokenSinkResult::RawData(RawKind::ScriptDataEscaped(_)) => {
                self.state = State::ScriptEscaped;
            }
            TokenSinkResult::Plaintext => self.state = State::Plaintext,
            _ => {}
        }
    }

    /// At a `<` in raw text: if an appropriate end tag follows, starts it
    /// and returns true.
    fn raw_end_tag(&mut self) -> bool {
        let Some(name) = &self.last_start_tag else {
            return false;
        };
        let rest = &self.bytes()[self.pos..];
        let n = name.len();
        let matched = rest.get(1) == Some(&b'/')
            && name.bytes().all(|b| b.is_ascii_alphabetic())
            && rest
                .get(2..2 + n)
                .is_some_and(|cand| cand.eq_ignore_ascii_case(name.as_bytes()))
            && rest
                .get(2 + n)
                .is_some_and(|&b| is_space(b) || b == b'/' || b == b'>');
        if !matched {
            return false;
        }
        let name = name.to_string();
        self.new_tag(TagKind::EndTag);
        self.tag_name = name;
        self.pos += 2 + n;
        self.state = State::TagName;
        true
    }

    // ---- comments and doctypes -------------------------------------------

    fn emit_comment(&mut self) {
        let data = StrTendril::from_slice(&self.comment);
        self.comment.clear();
        let _ = self.emit(Token::CommentToken(data));
    }

    fn start_doctype(&mut self) {
        self.doctype_name = None;
        self.public_id = None;
        self.system_id = None;
        self.force_quirks = false;
    }

    fn emit_doctype(&mut self) {
        let tendril = |s: Option<String>| s.map(|s| StrTendril::from_slice(&s));
        let doctype = Doctype {
            name: tendril(self.doctype_name.take()),
            public_id: tendril(self.public_id.take()),
            system_id: tendril(self.system_id.take()),
            force_quirks: self.force_quirks,
        };
        self.state = State::Data;
        let _ = self.emit(Token::DoctypeToken(doctype));
    }

    fn doctype_id(&mut self) -> &mut String {
        let id = match self.state {
            State::DoctypePublicId(_) => &mut self.public_id,
            _ => &mut self.system_id,
        };
        id.get_or_insert_with(String::new)
    }

    // ---- character references ------------------------------------------

    /// Decodes the character reference at `pos` (which holds `&`). Returns
    /// the number of bytes consumed and the characters, or `None` when the
    /// `&` is literal text.
    fn char_ref(&self, in_attr: bool) -> Option<(usize, char, Option<char>)> {
        let bytes = self.bytes();
        let start = self.pos + 1;
        match bytes.get(start) {
            Some(b'#') => self.numeric_char_ref(start + 1),
            Some(c) if c.is_ascii_alphanumeric() => {
                let mut end = start;
                let mut best = None;
                while let Some(&c) = bytes.get(end) {
                    if !(c.is_ascii_alphanumeric() || c == b';') {
                        break;
                    }
                    end += 1;
                    let Some(&(first, second)) = NAMED_ENTITIES.get(&self.input[start..end]) else {
                        break;
                    };
                    if first != 0 {
                        best = Some((end, first, second));
                    }
                    if c == b';' {
                        break;
                    }
                }
                let (end, first, second) = best?;
                if in_attr
                    && bytes[end - 1] != b';'
                    && bytes
                        .get(end)
                        .is_some_and(|&n| n == b'=' || n.is_ascii_alphanumeric())
                {
                    return None;
                }
                let second = if second == 0 {
                    None
                } else {
                    char::from_u32(second)
                };
                Some((end - self.pos, char::from_u32(first)?, second))
            }
            _ => None,
        }
    }

    fn numeric_char_ref(&self, mut i: usize) -> Option<(usize, char, Option<char>)> {
        let bytes = self.bytes();
        let hex = matches!(bytes.get(i), Some(b'x' | b'X'));
        if hex {
            i += 1;
        }
        let radix = if hex { 16 } else { 10 };
        let digits = i;
        let mut n: u32 = 0;
        while let Some(d) = bytes.get(i).and_then(|&c| char::from(c).to_digit(radix)) {
            n = n.saturating_mul(radix).saturating_add(d).min(0x11_0000);
            i += 1;
        }
        if i == digits {
            return None;
        }
        if bytes.get(i) == Some(&b';') {
            i += 1;
        }
        let c = match n {
            0 | 0xd800..=0xdfff | 0x11_0000.. => REPLACEMENT,
            0x80..=0x9f => C1_REPLACEMENTS[(n - 0x80) as usize]
                .or_else(|| char::from_u32(n))
                .unwrap_or(REPLACEMENT),
            _ => char::from_u32(n).unwrap_or(REPLACEMENT),
        };
        Some((i - self.pos, c, None))
    }

    fn text_char_ref(&mut self) {
        match self.char_ref(false) {
            Some((len, first, second)) => {
                self.push_text_char(first);
                if let Some(c) = second {
                    self.push_text_char(c);
                }
                self.pos += len;
            }
            None => {
                self.push_text(self.pos, self.pos + 1);
                self.pos += 1;
            }
        }
    }

    fn attr_char_ref(&mut self) {
        match self.char_ref(true) {
            Some((len, first, second)) => {
                self.attr_value.push_char(self.input, first);
                if let Some(c) = second {
                    self.attr_value.push_char(self.input, c);
                }
                self.pos += len;
            }
            None => {
                self.attr_value
                    .push_span(self.input, self.pos, self.pos + 1);
                self.pos += 1;
            }
        }
    }

    // ---- the state machine ----------------------------------------------

    fn run(&mut self, stop: impl Fn() -> bool) {
        while self.pos < self.input.len() {
            self.step();
            if self.state == State::Data && stop() {
                break;
            }
        }
        self.eof();
    }

    fn eof(&mut self) {
        match self.state {
            State::TagOpen => self.push_text(self.pos - 1, self.pos),
            State::EndTagOpen => self.push_text(self.pos - 2, self.pos),
            State::BogusComment
            | State::CommentStart
            | State::CommentStartDash
            | State::Comment
            | State::CommentLt
            | State::CommentLtBang
            | State::CommentLtBangDash
            | State::CommentLtBangDashDash
            | State::CommentEndDash
            | State::CommentEnd
            | State::CommentEndBang => self.emit_comment(),
            State::BogusDoctype => self.emit_doctype(),
            State::Doctype
            | State::BeforeDoctypeName
            | State::DoctypeName
            | State::AfterDoctypeName
            | State::AfterDoctypePublicKeyword
            | State::BeforeDoctypePublicId
            | State::DoctypePublicId(_)
            | State::AfterDoctypePublicId
            | State::BetweenDoctypeIds
            | State::AfterDoctypeSystemKeyword
            | State::BeforeDoctypeSystemId
            | State::DoctypeSystemId(_)
            | State::AfterDoctypeSystemId => {
                self.force_quirks = true;
                self.emit_doctype();
            }
            // An unfinished tag is dropped; text states have nothing pending.
            _ => {}
        }
        let _ = self.emit(Token::EOFToken);
    }

    /// Processes input from `pos`, which is in bounds.
    #[allow(clippy::too_many_lines)]
    fn step(&mut self) {
        let b = self.bytes()[self.pos];
        match self.state {
            State::Data => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr3(b'<', b'&', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.push_text(self.pos, self.pos + n);
                    self.pos += n;
                    return;
                }
                match b {
                    b'<' => {
                        self.pos += 1;
                        self.state = State::TagOpen;
                    }
                    b'&' => self.text_char_ref(),
                    _ => {
                        self.pos += 1;
                        self.emit_null();
                    }
                }
            }
            State::Rcdata => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr3(b'<', b'&', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.push_text(self.pos, self.pos + n);
                    self.pos += n;
                    return;
                }
                match b {
                    b'<' => self.raw_less_than(),
                    b'&' => self.text_char_ref(),
                    _ => self.replacement(),
                }
            }
            State::Rawtext | State::ScriptData => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr2(b'<', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.push_text(self.pos, self.pos + n);
                    self.pos += n;
                    return;
                }
                if b != b'<' {
                    self.replacement();
                } else if self.raw_end_tag() {
                    // Now in the tag name state.
                } else if self.state == State::ScriptData
                    && self.bytes().get(self.pos + 1) == Some(&b'!')
                {
                    self.push_text(self.pos, self.pos + 2);
                    self.pos += 2;
                    self.state = State::ScriptEscapeStart;
                } else {
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                }
            }
            State::Plaintext => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr(0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.push_text(self.pos, self.pos + n);
                    self.pos += n;
                } else {
                    self.replacement();
                }
            }
            State::TagOpen => match b {
                b'!' => {
                    self.pos += 1;
                    self.markup_declaration_open();
                }
                b'/' => {
                    self.pos += 1;
                    self.state = State::EndTagOpen;
                }
                b'?' => {
                    self.comment.clear();
                    self.state = State::BogusComment;
                }
                _ if b.is_ascii_alphabetic() => {
                    self.new_tag(TagKind::StartTag);
                    self.state = State::TagName;
                }
                _ => {
                    self.push_text(self.pos - 1, self.pos);
                    self.state = State::Data;
                }
            },
            State::EndTagOpen => match b {
                _ if b.is_ascii_alphabetic() => {
                    self.new_tag(TagKind::EndTag);
                    self.state = State::TagName;
                }
                b'>' => {
                    self.pos += 1;
                    self.state = State::Data;
                }
                _ => {
                    self.comment.clear();
                    self.state = State::BogusComment;
                }
            },
            State::TagName => {
                let end = self.run_until(|b| is_space(b) || matches!(b, b'/' | b'>' | 0));
                if end > self.pos {
                    push_lower(&mut self.tag_name, &self.input[self.pos..end]);
                    self.pos = end;
                    return;
                }
                self.pos += 1;
                match b {
                    b'/' => self.state = State::SelfClosingStartTag,
                    b'>' => self.emit_tag(),
                    0 => self.tag_name.push(REPLACEMENT),
                    _ => self.state = State::BeforeAttrName,
                }
            }
            State::BeforeAttrName => match b {
                _ if is_space(b) => self.pos += 1,
                b'/' | b'>' => self.state = State::AfterAttrName,
                b'=' => {
                    self.start_attr();
                    self.attr_name.push('=');
                    self.pos += 1;
                    self.state = State::AttrName;
                }
                _ => {
                    self.start_attr();
                    self.state = State::AttrName;
                }
            },
            State::AttrName => {
                let end = self.run_until(|b| is_space(b) || matches!(b, b'/' | b'>' | b'=' | 0));
                if end > self.pos {
                    push_lower(&mut self.attr_name, &self.input[self.pos..end]);
                    self.pos = end;
                    return;
                }
                match b {
                    b'=' => {
                        self.pos += 1;
                        self.state = State::BeforeAttrValue;
                    }
                    0 => {
                        self.pos += 1;
                        self.attr_name.push(REPLACEMENT);
                    }
                    _ => self.state = State::AfterAttrName,
                }
            }
            State::AfterAttrName => match b {
                _ if is_space(b) => self.pos += 1,
                b'/' => {
                    self.pos += 1;
                    self.state = State::SelfClosingStartTag;
                }
                b'=' => {
                    self.pos += 1;
                    self.state = State::BeforeAttrValue;
                }
                b'>' => {
                    self.pos += 1;
                    self.emit_tag();
                }
                _ => {
                    self.start_attr();
                    self.state = State::AttrName;
                }
            },
            State::BeforeAttrValue => match b {
                _ if is_space(b) => self.pos += 1,
                b'"' | b'\'' => {
                    self.pos += 1;
                    self.state = State::AttrValueQuoted(b);
                }
                b'>' => {
                    self.pos += 1;
                    self.emit_tag();
                }
                _ => self.state = State::AttrValueUnquoted,
            },
            State::AttrValueQuoted(quote) => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr3(quote, b'&', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.attr_value
                        .push_span(self.input, self.pos, self.pos + n);
                    self.pos += n;
                    return;
                }
                match b {
                    b'&' => self.attr_char_ref(),
                    0 => {
                        self.pos += 1;
                        self.attr_value.push_char(self.input, REPLACEMENT);
                    }
                    _ => {
                        self.pos += 1;
                        self.state = State::AfterAttrValueQuoted;
                    }
                }
            }
            State::AttrValueUnquoted => {
                let end = self.run_until(|b| is_space(b) || matches!(b, b'&' | b'>' | 0));
                if end > self.pos {
                    self.attr_value.push_span(self.input, self.pos, end);
                    self.pos = end;
                    return;
                }
                match b {
                    b'&' => self.attr_char_ref(),
                    b'>' => {
                        self.pos += 1;
                        self.emit_tag();
                    }
                    0 => {
                        self.pos += 1;
                        self.attr_value.push_char(self.input, REPLACEMENT);
                    }
                    _ => {
                        self.pos += 1;
                        self.state = State::BeforeAttrName;
                    }
                }
            }
            State::AfterAttrValueQuoted => match b {
                _ if is_space(b) => {
                    self.pos += 1;
                    self.state = State::BeforeAttrName;
                }
                b'/' => {
                    self.pos += 1;
                    self.state = State::SelfClosingStartTag;
                }
                b'>' => {
                    self.pos += 1;
                    self.emit_tag();
                }
                _ => self.state = State::BeforeAttrName,
            },
            State::SelfClosingStartTag => {
                if b == b'>' {
                    self.pos += 1;
                    self.self_closing = true;
                    self.emit_tag();
                } else {
                    self.state = State::BeforeAttrName;
                }
            }
            State::BogusComment => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr2(b'>', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.comment.push_str(&self.input[self.pos..self.pos + n]);
                    self.pos += n;
                    return;
                }
                self.pos += 1;
                if b == b'>' {
                    self.state = State::Data;
                    self.emit_comment();
                } else {
                    self.comment.push(REPLACEMENT);
                }
            }
            State::CommentStart => match b {
                b'-' => {
                    self.pos += 1;
                    self.state = State::CommentStartDash;
                }
                b'>' => {
                    self.pos += 1;
                    self.state = State::Data;
                    self.emit_comment();
                }
                _ => self.state = State::Comment,
            },
            State::CommentStartDash => match b {
                b'-' => {
                    self.pos += 1;
                    self.state = State::CommentEnd;
                }
                b'>' => {
                    self.pos += 1;
                    self.state = State::Data;
                    self.emit_comment();
                }
                _ => {
                    self.comment.push('-');
                    self.state = State::Comment;
                }
            },
            State::Comment => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr3(b'<', b'-', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.comment.push_str(&self.input[self.pos..self.pos + n]);
                    self.pos += n;
                    return;
                }
                self.pos += 1;
                match b {
                    b'<' => {
                        self.comment.push('<');
                        self.state = State::CommentLt;
                    }
                    b'-' => self.state = State::CommentEndDash,
                    _ => self.comment.push(REPLACEMENT),
                }
            }
            State::CommentLt => match b {
                b'!' => {
                    self.pos += 1;
                    self.comment.push('!');
                    self.state = State::CommentLtBang;
                }
                b'<' => {
                    self.pos += 1;
                    self.comment.push('<');
                }
                _ => self.state = State::Comment,
            },
            State::CommentLtBang => {
                if b == b'-' {
                    self.pos += 1;
                    self.state = State::CommentLtBangDash;
                } else {
                    self.state = State::Comment;
                }
            }
            State::CommentLtBangDash => {
                if b == b'-' {
                    self.pos += 1;
                    self.state = State::CommentLtBangDashDash;
                } else {
                    self.state = State::CommentEndDash;
                }
            }
            State::CommentLtBangDashDash => self.state = State::CommentEnd,
            State::CommentEndDash => {
                if b == b'-' {
                    self.pos += 1;
                    self.state = State::CommentEnd;
                } else {
                    self.comment.push('-');
                    self.state = State::Comment;
                }
            }
            State::CommentEnd => match b {
                b'>' => {
                    self.pos += 1;
                    self.state = State::Data;
                    self.emit_comment();
                }
                b'!' => {
                    self.pos += 1;
                    self.state = State::CommentEndBang;
                }
                b'-' => {
                    self.pos += 1;
                    self.comment.push('-');
                }
                _ => {
                    self.comment.push_str("--");
                    self.state = State::Comment;
                }
            },
            State::CommentEndBang => match b {
                b'-' => {
                    self.pos += 1;
                    self.comment.push_str("--!");
                    self.state = State::CommentEndDash;
                }
                b'>' => {
                    self.pos += 1;
                    self.state = State::Data;
                    self.emit_comment();
                }
                _ => {
                    self.comment.push_str("--!");
                    self.state = State::Comment;
                }
            },
            State::Doctype => {
                if is_space(b) {
                    self.pos += 1;
                }
                self.state = State::BeforeDoctypeName;
            }
            State::BeforeDoctypeName => match b {
                _ if is_space(b) => self.pos += 1,
                b'>' => {
                    self.pos += 1;
                    self.force_quirks = true;
                    self.emit_doctype();
                }
                0 => {
                    self.pos += 1;
                    self.doctype_name = Some(REPLACEMENT.to_string());
                    self.state = State::DoctypeName;
                }
                _ => {
                    self.doctype_name = Some(String::new());
                    self.state = State::DoctypeName;
                }
            },
            State::DoctypeName => {
                let end = self.run_until(|b| is_space(b) || matches!(b, b'>' | 0));
                if end > self.pos {
                    let name = self.doctype_name.get_or_insert_with(String::new);
                    push_lower(name, &self.input[self.pos..end]);
                    self.pos = end;
                    return;
                }
                self.pos += 1;
                match b {
                    b'>' => self.emit_doctype(),
                    0 => self
                        .doctype_name
                        .get_or_insert_with(String::new)
                        .push(REPLACEMENT),
                    _ => self.state = State::AfterDoctypeName,
                }
            }
            State::AfterDoctypeName => {
                let rest = &self.bytes()[self.pos..];
                let keyword = |k: &[u8]| rest.get(..6).is_some_and(|r| r.eq_ignore_ascii_case(k));
                if is_space(b) {
                    self.pos += 1;
                } else if b == b'>' {
                    self.pos += 1;
                    self.emit_doctype();
                } else if keyword(b"public") {
                    self.pos += 6;
                    self.state = State::AfterDoctypePublicKeyword;
                } else if keyword(b"system") {
                    self.pos += 6;
                    self.state = State::AfterDoctypeSystemKeyword;
                } else {
                    self.force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            }
            State::AfterDoctypePublicKeyword | State::BeforeDoctypePublicId => match b {
                _ if is_space(b) => {
                    self.pos += 1;
                    self.state = State::BeforeDoctypePublicId;
                }
                b'"' | b'\'' => {
                    self.pos += 1;
                    self.public_id = Some(String::new());
                    self.state = State::DoctypePublicId(b);
                }
                b'>' => {
                    self.pos += 1;
                    self.force_quirks = true;
                    self.emit_doctype();
                }
                _ => {
                    self.force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::AfterDoctypeSystemKeyword | State::BeforeDoctypeSystemId => match b {
                _ if is_space(b) => {
                    self.pos += 1;
                    self.state = State::BeforeDoctypeSystemId;
                }
                b'"' | b'\'' => {
                    self.pos += 1;
                    self.system_id = Some(String::new());
                    self.state = State::DoctypeSystemId(b);
                }
                b'>' => {
                    self.pos += 1;
                    self.force_quirks = true;
                    self.emit_doctype();
                }
                _ => {
                    self.force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::DoctypePublicId(quote) | State::DoctypeSystemId(quote) => {
                let end = self.run_until(|b| b == quote || matches!(b, b'>' | 0));
                if end > self.pos {
                    let (start, input) = (self.pos, self.input);
                    self.doctype_id().push_str(&input[start..end]);
                    self.pos = end;
                    return;
                }
                self.pos += 1;
                match b {
                    0 => self.doctype_id().push(REPLACEMENT),
                    b'>' => {
                        self.force_quirks = true;
                        self.emit_doctype();
                    }
                    _ if matches!(self.state, State::DoctypePublicId(_)) => {
                        self.state = State::AfterDoctypePublicId;
                    }
                    _ => self.state = State::AfterDoctypeSystemId,
                }
            }
            State::AfterDoctypePublicId | State::BetweenDoctypeIds => match b {
                _ if is_space(b) => {
                    self.pos += 1;
                    self.state = State::BetweenDoctypeIds;
                }
                b'>' => {
                    self.pos += 1;
                    self.emit_doctype();
                }
                b'"' | b'\'' => {
                    self.pos += 1;
                    self.system_id = Some(String::new());
                    self.state = State::DoctypeSystemId(b);
                }
                _ => {
                    self.force_quirks = true;
                    self.state = State::BogusDoctype;
                }
            },
            State::AfterDoctypeSystemId => match b {
                _ if is_space(b) => self.pos += 1,
                b'>' => {
                    self.pos += 1;
                    self.emit_doctype();
                }
                _ => self.state = State::BogusDoctype,
            },
            State::BogusDoctype => {
                let rest = &self.bytes()[self.pos..];
                match memchr::memchr(b'>', rest) {
                    Some(n) => {
                        self.pos += n + 1;
                        self.emit_doctype();
                    }
                    None => self.pos = self.input.len(),
                }
            }
            State::CdataSection => self.cdata_section(),
            State::ScriptEscapeStart | State::ScriptEscapeStartDash => {
                if b == b'-' {
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                    self.state = if self.state == State::ScriptEscapeStart {
                        State::ScriptEscapeStartDash
                    } else {
                        State::ScriptEscapedDashDash
                    };
                } else {
                    self.state = State::ScriptData;
                }
            }
            State::ScriptEscaped => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr3(b'-', b'<', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.push_text(self.pos, self.pos + n);
                    self.pos += n;
                    return;
                }
                match b {
                    b'-' => {
                        self.push_text(self.pos, self.pos + 1);
                        self.pos += 1;
                        self.state = State::ScriptEscapedDash;
                    }
                    b'<' => self.script_escaped_less_than(),
                    _ => self.replacement(),
                }
            }
            State::ScriptEscapedDash | State::ScriptEscapedDashDash => match b {
                b'-' => {
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                    self.state = State::ScriptEscapedDashDash;
                }
                b'>' if self.state == State::ScriptEscapedDashDash => {
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                    self.state = State::ScriptData;
                }
                0 => {
                    self.replacement();
                    self.state = State::ScriptEscaped;
                }
                _ => self.state = State::ScriptEscaped,
            },
            State::ScriptDoubleEscapeStart | State::ScriptDoubleEscapeEnd => {
                let start = self.state == State::ScriptDoubleEscapeStart;
                if is_space(b) || b == b'/' || b == b'>' {
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                    self.state = match (self.temp == "script", start) {
                        (true, true) | (false, false) => State::ScriptDoubleEscaped,
                        _ => State::ScriptEscaped,
                    };
                } else if b.is_ascii_alphabetic() {
                    self.temp.push(char::from(b.to_ascii_lowercase()));
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                } else {
                    self.state = if start {
                        State::ScriptEscaped
                    } else {
                        State::ScriptDoubleEscaped
                    };
                }
            }
            State::ScriptDoubleEscaped => {
                let rest = &self.bytes()[self.pos..];
                let n = memchr::memchr3(b'-', b'<', 0, rest).unwrap_or(rest.len());
                if n > 0 {
                    self.push_text(self.pos, self.pos + n);
                    self.pos += n;
                    return;
                }
                self.script_double_escaped_special(b, State::ScriptDoubleEscapedDash);
            }
            State::ScriptDoubleEscapedDash | State::ScriptDoubleEscapedDashDash => match b {
                b'-' | b'<' | 0 => {
                    self.script_double_escaped_special(b, State::ScriptDoubleEscapedDashDash);
                }
                b'>' if self.state == State::ScriptDoubleEscapedDashDash => {
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                    self.state = State::ScriptData;
                }
                _ => self.state = State::ScriptDoubleEscaped,
            },
            State::ScriptDoubleEscapedLt => {
                if b == b'/' {
                    self.temp.clear();
                    self.push_text(self.pos, self.pos + 1);
                    self.pos += 1;
                    self.state = State::ScriptDoubleEscapeEnd;
                } else {
                    self.state = State::ScriptDoubleEscaped;
                }
            }
        }
    }

    /// A NUL in a text state that replaces it with U+FFFD.
    fn replacement(&mut self) {
        self.pos += 1;
        self.push_text_char(REPLACEMENT);
    }

    /// `<` in RCDATA, RAWTEXT or script data: an end tag or literal text.
    fn raw_less_than(&mut self) {
        if !self.raw_end_tag() {
            self.push_text(self.pos, self.pos + 1);
            self.pos += 1;
        }
    }

    fn script_escaped_less_than(&mut self) {
        if self.raw_end_tag() {
            return;
        }
        self.push_text(self.pos, self.pos + 1);
        self.pos += 1;
        if self
            .bytes()
            .get(self.pos)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            self.temp.clear();
            self.state = State::ScriptDoubleEscapeStart;
        }
    }

    /// `-`, `<` or NUL in the script double-escaped states. `dash` is the
    /// state a `-` leads to.
    fn script_double_escaped_special(&mut self, b: u8, dash: State) {
        match b {
            b'-' => {
                self.push_text(self.pos, self.pos + 1);
                self.pos += 1;
                self.state = dash;
            }
            b'<' => {
                self.push_text(self.pos, self.pos + 1);
                self.pos += 1;
                self.state = State::ScriptDoubleEscapedLt;
            }
            _ => {
                self.replacement();
                self.state = State::ScriptDoubleEscaped;
            }
        }
    }

    /// After `<!`.
    fn markup_declaration_open(&mut self) {
        let rest = &self.bytes()[self.pos..];
        if rest.starts_with(b"--") {
            self.pos += 2;
            self.comment.clear();
            self.state = State::CommentStart;
        } else if rest
            .get(..7)
            .is_some_and(|r| r.eq_ignore_ascii_case(b"doctype"))
        {
            self.pos += 7;
            self.start_doctype();
            self.state = State::Doctype;
        } else if rest.starts_with(b"[CDATA[") && {
            self.flush_text();
            self.sink
                .adjusted_current_node_present_but_not_in_html_namespace()
        } {
            self.pos += 7;
            self.state = State::CdataSection;
        } else {
            self.comment.clear();
            self.state = State::BogusComment;
        }
    }

    fn cdata_section(&mut self) {
        let rest = &self.bytes()[self.pos..];
        let (len, next) = match memchr::memmem::find(rest, b"]]>") {
            Some(n) => (n, self.pos + n + 3),
            None => (rest.len(), self.input.len()),
        };
        let end = self.pos + len;
        let mut start = self.pos;
        while let Some(n) = memchr::memchr(0, &self.bytes()[start..end]) {
            self.push_text(start, start + n);
            self.emit_null();
            start += n + 1;
        }
        self.push_text(start, end);
        self.pos = next;
        self.state = State::Data;
    }
}

#[cfg(test)]
mod tests {
    //! Differential tests: every input must produce exactly the tree that
    //! html5ever's own tokenizer produces.

    use std::fmt::Write;

    use html5ever::{QualName, local_name, ns};

    use crate::sink::{self, reference};
    use crate::tree::{Data, Edge, NodeId, Tree};

    fn dump(tree: &Tree, root: NodeId) -> String {
        let mut out = String::new();
        let mut depth = 0usize;
        for edge in tree.traverse(root) {
            let id = match edge {
                Edge::Open(id) => id,
                Edge::Close(_) => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
            };
            let pad = "  ".repeat(depth);
            depth += 1;
            let line = match tree.data(id) {
                Some(Data::Document) => "#document".to_owned(),
                Some(Data::Fragment) => "#fragment".to_owned(),
                Some(Data::Doctype(s)) => format!("<!DOCTYPE {:?}>", tree.str(s)),
                Some(Data::Text(s)) => format!("{:?}", tree.str(s)),
                Some(Data::Comment(s)) => format!("<!-- {:?} -->", tree.str(s)),
                Some(Data::Element(el)) => {
                    let mut line = format!("<{:?} {}", el.name.ns, el.name.local);
                    for a in &el.attrs {
                        let _ = write!(
                            line,
                            " {:?}:{}={:?}",
                            a.name.ns,
                            a.name.local,
                            tree.str(&a.value)
                        );
                    }
                    line
                }
                None => "?".to_owned(),
            };
            let _ = writeln!(out, "{pad}{line}");
        }
        out
    }

    fn check_document(html: &str) {
        let ours = dump(&sink::parse_document(html), NodeId::ROOT);
        let theirs = dump(&reference::parse_document(html), NodeId::ROOT);
        assert_eq!(ours, theirs, "document mismatch for {html:?}");
    }

    fn check_fragment(html: &str, context: &QualName) {
        let (tree, holder) = sink::parse_fragment(html, context.clone(), usize::MAX);
        let (ref_tree, ref_holder) = reference::parse_fragment(html, context.clone());
        let ours = holder.map(|h| dump(&tree, h));
        let theirs = ref_holder.map(|h| dump(&ref_tree, h));
        assert_eq!(
            ours, theirs,
            "fragment mismatch in <{}> for {html:?}",
            context.local
        );
    }

    fn contexts() -> Vec<QualName> {
        [
            local_name!("div"),
            local_name!("textarea"),
            local_name!("title"),
            local_name!("script"),
            local_name!("style"),
            local_name!("plaintext"),
            local_name!("table"),
            local_name!("select"),
            local_name!("template"),
        ]
        .into_iter()
        .map(|local| QualName::new(None, ns!(html), local))
        .chain([QualName::new(None, ns!(svg), local_name!("svg"))])
        .collect()
    }

    fn check(html: &str) {
        check_document(html);
        for context in contexts() {
            check_fragment(html, &context);
        }
    }

    const CASES: &[&str] = &[
        "",
        "plain text",
        "\u{feff}<p>bom",
        "a\r\nb\rc\n\rd",
        "<pre>\nfirst</pre><pre>\r\nsecond</pre><textarea>\nt</textarea>",
        "<pre>&#10;x</pre>",
        "<!DOCTYPE html><title>x</title>",
        "<!doctype HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\" \"http://www.w3.org/TR/html4/strict.dtd\"><p>a<table>",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\"><p><table></table>",
        "<!DOCTYPE html SYSTEM 'about:legacy-compat'>",
        "<!DOCTYPE><p><table>",
        "<!DOCTYPE html bogus><p><table>",
        "<!DOCTYPE html PUBLIC>",
        "<!DOCTYPE html PUBLIC\"x\"'y'>",
        "<!DOCTYPE html SYSTEM\"x\" junk>",
        "<!DOCTYPE html PUBLIC \"a>",
        "<!DOCTYPE html PUBLIC \"a\" \0 'b'>",
        "<!doctype \0html>",
        "<!doctype",
        "<!doctype html public",
        "<p>a<!-- c -->b<!---->c<!--->d<!-->e",
        "<!-- a -- b --!> c --!-> <!-- <!-- nested --> -->",
        "<!--<!---->x<!--<!-x-->y<!--a<!--->",
        "<!--a--!x-->b",
        "<!--a---->",
        "<!--",
        "<!-- unfinished -",
        "<!-x> <? pi ?> </ bogus> </> <!> <!-",
        "<p id=a id=b class=c CLASS=d>dup</p>",
        "<div a b=1 c='2' d=\"3\" e = 4 f=g/>x</div>",
        "<a href=a&amp;b&ampc&amp=d&notit&notin;x>link</a>",
        "<a title='&#x41;&#65;&#0;&#xD800;&#x110000;&#128;&#x9F;&#;&#x;&#12345678901234567890;'>n</a>",
        "&amp &amp; &AMP; &ampx &notit; &notin; &lt&gt &copy2020 &#x26 &#38 &#x &# & &; &zzzz; &CounterClockwiseContourIntegral;",
        "&#128;&#130;&#x81;&#x8d;&#xfdd0;&#x1;&#13;&#xb;",
        "<p a='&lt;' b=\"&gt\" c=&quot d=&quotx e=&quot=>x",
        "<div\0x a\0=b\0c>\0</div>",
        "a\0b<p>\0</p><table>\0<tr>\0x",
        "<script>a<b && c </s </scrip </script x>z",
        "<script>if (a <!-- b) { c --> d }</script>",
        "<script><!-- <script> x </script> y --> </script>z",
        "<script><!--<script></script></script>after",
        "<script><!-- -<x --- > -- > --></script>",
        "<script><!--<script>-<-->--</script>",
        "<script><!--<sCrIpT x>--></ScRiPt>",
        "<script>\0<!--\0-\0--\0<script>\0-\0--\0</script></script>",
        "<script></SCRIPT\t>t</script/>u",
        "<style>a</style b>c</STYLE>d<style></style",
        "<title>a<b>&amp;</title><textarea><p>&lt;</textarea >",
        "<title>a</titlex></title>",
        "<xmp><b>&amp;</xmp><iframe><b></iframe><noembed><b></noembed><noframes><b></noframes>",
        "<noscript><b>x</b></noscript>",
        "<plaintext><b>&amp;</plaintext></b>\0",
        "<svg><![CDATA[a<b\0]]c]]>d</svg><p><![CDATA[x]]>",
        "<math><mi><![CDATA[x]]></mi><mtext><![CDATA[y]]></mtext></math>",
        "<svg><![CDATA[unterminated",
        "<svg><foreignObject><![CDATA[x]]></foreignObject><desc><![CDATA[y]]></desc></svg>",
        "<svg viewBox='0 0 1 1' xlink:href=x xml:lang=en XMLNS=y><path D=a /></svg>",
        "<table><tr><td>a<td>b</table>x<table> <tr> </table>",
        "<select><option>a<optgroup><option>b</select>",
        "<template><p>a</template><template><tr><td>x</template>",
        "<a><b><c></a></b>",
        "<p><b>1<i>2</p>3</i>4",
        "<p>a</p></p></br></div>",
        "< p><p <p>x<a <b>",
        "<p/x><br/><img/ src=x/>",
        "<p a=\"x\"b=y>",
        "<p a=\"x\"/b>",
        "<p a/=b>",
        "<p =a>",
        "<p a='x",
        "<p a=",
        "<p a",
        "<p",
        "<",
        "</",
        "</p",
        "a<",
        "a</",
        "<a b='c'",
        "<1>a</1><a.b>c<é>d</é><ÉCOLE>",
        "<P CLASS=Upper>Mixed</p>",
        "<div>é ü 日本語 🎉 &eacute; &#x1F600;</div>",
        "<body><frameset></frameset>",
        "<frameset><frame></frameset>a",
        "<head><meta charset=utf-8><base href=/x><link rel=x></head>\n<body>",
        "<li>a<li>b<dd>c<dt>d<ul><li>e</ul>",
        "<form><input><form><input></form>",
        "<button><button>x",
        "<h1><h2>x</h1></h2>",
        "<ruby>a<rt>b<rp>c</ruby>",
        "<image src=x><isindex><xmp></xmp>",
        "<math><mtext><b>x</b></mtext><annotation-xml encoding=text/html><p>y</p></annotation-xml></math>",
        "<svg><title><p>x</p></title></svg>",
        "<table><caption><table></table></caption></table>",
        "<p>text<script>s</script>text</p>",
        "<html lang=en><html class=x><body id=y><body class=z>",
    ];

    #[test]
    fn hand_picked_cases_match_html5ever() {
        for case in CASES {
            check(case);
        }
    }

    /// Pieces that exercise every tokenizer state, glued together at random.
    const PIECES: &[&str] = &[
        "<",
        ">",
        "/",
        "!",
        "-",
        "--",
        "?",
        "'",
        "\"",
        "=",
        "&",
        ";",
        "#",
        "x",
        " ",
        "\t",
        "\n",
        "\r",
        "\0",
        "a",
        "B",
        "1",
        "é",
        "日",
        "]]>",
        "<![CDATA[",
        "<!--",
        "-->",
        "--!>",
        "<!DOCTYPE",
        "PUBLIC",
        "SYSTEM",
        "html",
        "<p",
        "</p",
        "<div",
        "</div>",
        "<script>",
        "</script>",
        "<!--<script>",
        "<style>",
        "</style>",
        "<title>",
        "</title>",
        "<textarea>",
        "<plaintext>",
        "<svg>",
        "</svg>",
        "<math>",
        "<table>",
        "<tr>",
        "<td>",
        "<select>",
        "<template>",
        "&amp",
        "&amp;",
        "&notin",
        "&#x41",
        "&#65;",
        "&#0;",
        "class=",
        "id='",
        "<pre>",
        "<b>",
        "<i>",
        "</b>",
        "<br/>",
        "<!",
        "</",
    ];

    #[test]
    fn random_documents_match_html5ever() {
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let iterations = std::env::var("TOKENIZER_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3000);
        for _ in 0..iterations {
            let len = 1 + next() % 24;
            let mut html = String::new();
            for _ in 0..len {
                html.push_str(PIECES[(next() % PIECES.len() as u64) as usize]);
            }
            check(&html);
        }
    }
}
