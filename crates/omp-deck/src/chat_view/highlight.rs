//! Asynchronous semantic syntax highlighting for code, diffs and Markdown fences.
//!
//! A prior generation is reusable while the worker is parsing, but only for lines whose text
//! still matches. Streaming changes resume from the last viable parse checkpoint.

use std::cell::Cell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use crate::runtime::Runtime;

/// Lines longer than this are left plain (a minified bundle would stall the worker).
const MAX_LINE_BYTES: usize = 1000;
/// Lines highlighted of one block; the rest stays plain (the blocks draw at most 2000 rows).
const MAX_LINES: usize = 3000;
/// Lines highlighted of a whole file ([`Cache::file`]).
const MAX_FILE_LINES: usize = 60_000;
/// A parse state is kept every this many lines, to resume a re-parse from.
const CHECKPOINT_EVERY: usize = 32;
/// Results kept per view; past it the least recently used of those the frame does not draw go.
const MAX_SLOTS: usize = 192;
/// Longest the worker parses one request before it settles for the lines done so far.
const BUDGET: Duration = Duration::from_millis(200);

// ---- tokens ---------------------------------------------------------------------------------

/// What a token of source text is, independent of any colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tok {
    Plain,
    Comment,
    Keyword,
    Operator,
    Punct,
    Str,
    Escape,
    Number,
    Const,
    Func,
    Type,
    Tag,
    Attr,
    Key,
    Macro,
    Err,
}

impl Tok {
    pub const ALL: [Tok; 16] = [
        Tok::Plain,
        Tok::Comment,
        Tok::Keyword,
        Tok::Operator,
        Tok::Punct,
        Tok::Str,
        Tok::Escape,
        Tok::Number,
        Tok::Const,
        Tok::Func,
        Tok::Type,
        Tok::Tag,
        Tok::Attr,
        Tok::Key,
        Tok::Macro,
        Tok::Err,
    ];
}

/// Scope prefix → token, most specific first: a scope takes the first row it matches, and a token's
/// scopes are tried innermost first (so `punctuation.definition.string` inside a string is a string).
const TABLE: &[(&str, Tok)] = &[
    ("comment", Tok::Comment),
    ("punctuation.definition.comment", Tok::Comment),
    ("string.regexp", Tok::Escape),
    ("constant.character.escape", Tok::Escape),
    ("constant.other.placeholder", Tok::Escape),
    ("punctuation.section.interpolation", Tok::Escape),
    ("punctuation.definition.template-expression", Tok::Escape),
    ("string", Tok::Str),
    ("punctuation.definition.string", Tok::Str),
    ("constant.numeric", Tok::Number),
    ("constant.other.color", Tok::Number),
    ("constant.language", Tok::Const),
    ("constant", Tok::Const),
    ("support.constant", Tok::Const),
    ("variable.language", Tok::Const),
    ("variable.other.constant", Tok::Const),
    ("keyword.operator", Tok::Operator),
    ("keyword", Tok::Keyword),
    ("storage.type.annotation", Tok::Macro),
    ("storage.type", Tok::Keyword),
    ("storage", Tok::Keyword),
    ("variable.annotation", Tok::Macro),
    ("punctuation.definition.annotation", Tok::Macro),
    ("support.macro", Tok::Macro),
    ("entity.name.macro", Tok::Macro),
    ("entity.name.function.preprocessor", Tok::Macro),
    ("entity.name.function", Tok::Func),
    ("support.function", Tok::Func),
    ("variable.function", Tok::Func),
    ("support.type.property-name", Tok::Key),
    ("entity.name.type", Tok::Type),
    ("entity.name.class", Tok::Type),
    ("entity.name.struct", Tok::Type),
    ("entity.name.enum", Tok::Type),
    ("entity.name.trait", Tok::Type),
    ("entity.name.impl", Tok::Type),
    ("entity.name.interface", Tok::Type),
    ("entity.name.union", Tok::Type),
    ("entity.name.namespace", Tok::Type),
    ("entity.name.module", Tok::Type),
    ("entity.other.inherited-class", Tok::Type),
    ("support.type", Tok::Type),
    ("support.class", Tok::Type),
    ("entity.name.tag.yaml", Tok::Key),
    ("entity.name.tag.toml", Tok::Key),
    ("entity.name.tag", Tok::Tag),
    ("entity.name.section", Tok::Func),
    ("entity.name.table", Tok::Func),
    ("entity.other.attribute-name", Tok::Attr),
    ("variable.parameter.option", Tok::Attr),
    ("variable.parameter", Tok::Plain),
    ("markup.inserted", Tok::Str),
    ("markup.deleted", Tok::Tag),
    ("markup.heading", Tok::Func),
    ("markup.raw", Tok::Str),
    ("markup.underline", Tok::Attr),
    ("punctuation", Tok::Punct),
    ("invalid", Tok::Err),
];

/// Scopes whose strings and bare words are a mapping/object key.
const KEY_SCOPES: &[&str] = &[
    "meta.object-literal.key",
    "meta.structure.dictionary.key",
    "meta.mapping.key",
];

/// Words that `storage.type` marks in several languages but that name a type, not a keyword.
const PRIMITIVES: &[&str] = &[
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32",
    "f64", "bool", "char", "str", "int", "long", "short", "float", "double", "void", "byte",
    "unsigned", "signed", "string", "number", "boolean", "any", "object", "size_t", "uint8_t",
    "uint16_t", "uint32_t", "uint64_t", "int8_t", "int16_t", "int32_t", "int64_t",
];

struct Table {
    /// Scope, token, whether the row is the bare `storage.type`.
    rows: Vec<(Scope, Tok, bool)>,
    keys: Vec<Scope>,
}

impl Table {
    fn new() -> Table {
        Table {
            rows: TABLE
                .iter()
                .filter_map(|(s, t)| Some((Scope::new(s).ok()?, *t, *s == "storage.type")))
                .collect(),
            keys: KEY_SCOPES
                .iter()
                .filter_map(|s| Scope::new(s).ok())
                .collect(),
        }
    }

    /// The token of the text `word` under `stack`.
    fn classify(&self, stack: &ScopeStack, word: &str) -> Tok {
        let mut found = None;
        let mut in_key = false;
        for scope in stack.as_slice().iter().rev() {
            if self.keys.iter().any(|k| k.is_prefix_of(*scope)) {
                in_key = true;
            }
            if found.is_none()
                && let Some((_, tok, storage)) =
                    self.rows.iter().find(|(p, _, _)| p.is_prefix_of(*scope))
            {
                found = Some(if *storage && scope.len() <= 3 && is_primitive(word) {
                    Tok::Type
                } else {
                    *tok
                });
            }
        }
        match found {
            None | Some(Tok::Str) if in_key => Tok::Key,
            // `in`, `as`, `and`, `instanceof`: operators of the grammar spelt as words read as
            // keywords.
            Some(Tok::Operator)
                if !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphabetic()) =>
            {
                Tok::Keyword
            }
            Some(t) => t,
            None => Tok::Plain,
        }
    }
}

fn is_primitive(word: &str) -> bool {
    PRIMITIVES.contains(&word)
}

// ---- results --------------------------------------------------------------------------------

/// A run of one token ending at byte `end` (it starts where the previous one ends).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub end: u32,
    pub tok: Tok,
}

#[derive(Clone)]
struct Line {
    hash: u64,
    /// The parse state was reset before this line (a new hunk).
    reset: bool,
    spans: Arc<[Span]>,
}

#[derive(Clone)]
struct Checkpoint {
    line: usize,
    parse: ParseState,
    stack: ScopeStack,
}

/// The highlight of one text: the tokens of each line.
#[derive(Default)]
pub struct Spans {
    syntax: Option<String>,
    lines: Vec<Line>,
    cps: Vec<Checkpoint>,
}

impl Spans {
    /// The tokens of line `i` when it still reads `text` (else — or when the line is past the
    /// highlighted range — `None`: draw it plain).
    pub fn line(&self, i: usize, text: &str) -> Option<&[Span]> {
        let l = self.lines.get(i)?;
        (l.hash == hash_line(text)).then_some(&l.spans[..])
    }

    /// Whether nothing is coloured (unknown language).
    #[cfg(test)]
    pub fn is_plain(&self) -> bool {
        self.syntax.is_none()
    }

    #[cfg(test)]
    fn toks(&self, i: usize, text: &str) -> Vec<(String, Tok)> {
        let Some(spans) = self.line(i, text) else {
            return Vec::new();
        };
        let mut from = 0usize;
        spans
            .iter()
            .map(|s| {
                let r = (text[from..s.end as usize].to_owned(), s.tok);
                from = s.end as usize;
                r
            })
            .collect()
    }
}

fn hash_line(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

// ---- parsing --------------------------------------------------------------------------------

/// A text to highlight: its lines (without line ends), where the parse state restarts (`resets`,
/// ascending line indices; line 0 always starts fresh) and the language hints.
pub struct Source {
    pub lang: String,
    pub path: String,
    pub lines: Lines,
    pub resets: Vec<u32>,
}

/// The lines of a [`Source`].
pub enum Lines {
    Own(Vec<String>),
    /// A file, which may have millions of them: not copied.
    File(Arc<deck_core::source::Text>),
}

impl Lines {
    fn len(&self) -> usize {
        match self {
            Lines::Own(lines) => lines.len(),
            Lines::File(text) => text.len(),
        }
    }

    fn get(&self, i: usize) -> &str {
        match self {
            Lines::Own(lines) => &lines[i],
            Lines::File(text) => text.line(i).unwrap_or_default(),
        }
    }
}

impl FromIterator<String> for Lines {
    fn from_iter<T: IntoIterator<Item = String>>(lines: T) -> Self {
        Lines::Own(lines.into_iter().collect())
    }
}

/// The syntax for a fence/`lang` tag or, failing that, a file path (`None`: plain text).
fn resolve<'a>(set: &'a SyntaxSet, lang: &str, path: &str) -> Option<&'a SyntaxReference> {
    let tag = lang
        .trim()
        .split(|c: char| c == ',' || c == '{' || c.is_whitespace())
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let plain = set.find_syntax_plain_text();
    let found = (!tag.is_empty())
        .then(|| {
            let token = alias(&tag);
            set.find_syntax_by_token(token)
                .or_else(|| set.find_syntax_by_extension(token))
        })
        .flatten()
        .or_else(|| {
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            if file.is_empty() {
                return None;
            }
            set.find_syntax_by_extension(file).or_else(|| {
                file.rsplit_once('.').and_then(|(_, ext)| {
                    set.find_syntax_by_extension(alias(&ext.to_ascii_lowercase()))
                })
            })
        });
    found.filter(|s| s.name != plain.name)
}

/// Names the bundled syntaxes know under another token.
fn alias(tag: &str) -> &str {
    match tag {
        "node" | "nodejs" => "js",
        "shell" | "sh" | "bash" | "zsh" | "fish" | "shellscript" | "console" | "shell-session" => {
            "sh"
        }
        "yml" => "yaml",
        "jsonc" | "json5" | "jsonl" | "ndjson" => "json",
        "c++" | "cc" | "cxx" | "hpp" | "hxx" => "cpp",
        "golang" => "go",
        "csharp" => "cs",
        "py3" | "python3" => "py",
        "rust" => "rs",
        "ruby" => "rb",
        "make" | "mk" => "makefile",
        "patch" => "diff",
        "text" | "txt" | "plain" | "plaintext" | "log" | "output" | "none" => "",
        other => other,
    }
}

/// Highlights `src` (reusing what `prev` still holds of an earlier version of the same text).
/// `stop` is asked every [`CHECKPOINT_EVERY`] lines; once it says so the lines parsed so far are
/// the result and the rest stays plain.
fn highlight(
    set: &SyntaxSet,
    table: &Table,
    src: &Source,
    prev: Option<&Spans>,
    stop: &mut dyn FnMut() -> bool,
) -> Spans {
    let Some(syntax) = resolve(set, &src.lang, &src.path) else {
        return Spans::default();
    };
    let total = src.lines.len().min(MAX_FILE_LINES);
    let reset_at = |i: usize| i == 0 || src.resets.binary_search(&(i as u32)).is_ok();

    let mut out = Spans {
        syntax: Some(syntax.name.clone()),
        lines: Vec::with_capacity(total),
        cps: Vec::new(),
    };
    let mut start = 0usize;
    let mut parse = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    if let Some(p) = prev.filter(|p| p.syntax.as_deref() == Some(syntax.name.as_str())) {
        let same = (0..total.min(p.lines.len()))
            .take_while(|&i| {
                p.lines[i].hash == hash_line(src.lines.get(i)) && p.lines[i].reset == reset_at(i)
            })
            .count();
        // A checkpoint holds the state after its line's reset: it serves the line right after
        // the shared prefix only when that line resets (or not) as it did, else its state is
        // the other one's.
        let usable = |c: &&Checkpoint| {
            c.line < same
                || (c.line == same
                    && p.lines
                        .get(c.line)
                        .is_some_and(|l| l.reset == reset_at(c.line)))
        };
        if let Some(cp) = p.cps.iter().rev().find(usable) {
            start = cp.line;
            parse = cp.parse.clone();
            stack = cp.stack.clone();
            out.lines.extend_from_slice(&p.lines[..start]);
            out.cps
                .extend(p.cps.iter().filter(|c| c.line < start).cloned());
        }
    }

    let mut buf = String::new();
    for i in start..total {
        if i > start && i % CHECKPOINT_EVERY == 0 && stop() {
            break;
        }
        let text = src.lines.get(i);
        let reset = reset_at(i);
        if reset {
            parse = ParseState::new(syntax);
            stack = ScopeStack::new();
        }
        if i % CHECKPOINT_EVERY == 0 {
            out.cps.push(Checkpoint {
                line: i,
                parse: parse.clone(),
                stack: stack.clone(),
            });
        }
        let hash = hash_line(text);
        if text.len() > MAX_LINE_BYTES {
            out.lines.push(Line {
                hash,
                reset,
                spans: Arc::from(Vec::new()),
            });
            continue;
        }
        buf.clear();
        buf.push_str(text);
        buf.push('\n');
        let Ok(ops) = parse.parse_line(&buf, set) else {
            // A grammar that does not hold together (a context it names is missing): this line
            // and the rest stay plain. Regex search errors are no-matches to syntect, not this.
            break;
        };
        let mut spans: Vec<Span> = Vec::new();
        let mut last = 0usize;
        let mut emit = |from: usize, to: usize, stack: &ScopeStack| {
            let to = to.min(text.len());
            if to <= from {
                return;
            }
            let tok = table.classify(stack, &text[from..to]);
            match spans.last_mut() {
                Some(s) if s.tok == tok => s.end = to as u32,
                _ => spans.push(Span {
                    end: to as u32,
                    tok,
                }),
            }
        };
        for (at, op) in ops {
            emit(last, at, &stack);
            last = last.max(at);
            if stack.apply(&op).is_err() {
                break;
            }
        }
        emit(last, text.len(), &stack);
        out.lines.push(Line {
            hash,
            reset,
            spans: spans.into(),
        });
    }
    out
}

// ---- worker ---------------------------------------------------------------------------------

struct Slot {
    /// The generation last asked for.
    gen_: u64,
    /// The frame this slot was last asked for in.
    used: u64,
    /// The newest text asked for, until the worker takes it.
    want: Option<Source>,
    /// Latest result, with the generation it was parsed for (an earlier one while a newer is
    /// computed).
    result: Option<(u64, Arc<Spans>)>,
    queued: bool,
}

impl Slot {
    fn hl(&self) -> Option<Hl> {
        self.result.as_ref().map(|(g, spans)| Hl {
            spans: Arc::clone(spans),
            exact: *g == self.gen_,
        })
    }
}

#[derive(Default)]
struct Slots {
    map: HashMap<String, Slot>,
}

impl Slots {
    /// Makes room for one more slot: drops the least recently used among those not asked for in
    /// `frame`. Slots the current frame still draws stay, so a frame that shows more blocks than
    /// [`MAX_SLOTS`] never evicts what it is about to need again.
    fn make_room(&mut self, frame: u64) {
        let excess = (self.map.len() + 1).saturating_sub(MAX_SLOTS);
        if excess == 0 {
            return;
        }
        let mut stale: Vec<(u64, &String)> = self
            .map
            .iter()
            .filter(|(_, v)| v.used < frame)
            .map(|(k, v)| (v.used, k))
            .collect();
        stale.sort_unstable();
        let drop: Vec<String> = stale
            .into_iter()
            .take(excess)
            .map(|(_, k)| k.clone())
            .collect();
        for k in drop {
            self.map.remove(&k);
        }
    }
}

struct Job {
    slots: Arc<Mutex<Slots>>,
    key: String,
    ctx: Runtime,
}

fn lock(m: &Mutex<Slots>) -> MutexGuard<'_, Slots> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The worker's queue; `None` when the thread could not start (everything then stays plain).
fn queue() -> Option<&'static Sender<Job>> {
    static TX: LazyLock<Option<Sender<Job>>> = LazyLock::new(|| {
        let (tx, rx) = channel::<Job>();
        std::thread::Builder::new()
            .name("chat-highlight".into())
            .spawn(move || {
                // Loaded here, never on the UI thread.
                let set = two_face::syntax::extra_newlines();
                let table = Table::new();
                for job in rx {
                    let _ = catch_unwind(AssertUnwindSafe(|| run(&set, &table, &job)));
                    job.ctx.request_repaint();
                }
            })
            .ok()
            .map(|_| tx)
    });
    TX.as_ref()
}

fn run(set: &SyntaxSet, table: &Table, job: &Job) {
    let (src, prev, gen_) = {
        let mut s = lock(&job.slots);
        let Some(slot) = s.map.get_mut(&job.key) else {
            return;
        };
        slot.queued = false;
        let Some(src) = slot.want.take() else {
            return;
        };
        (
            src,
            slot.result.as_ref().map(|(_, r)| Arc::clone(r)),
            slot.gen_,
        )
    };
    let started = Instant::now();
    let stale = Cell::new(false);
    let mut stop = || {
        if started.elapsed() > BUDGET {
            return true;
        }
        // A newer generation is waiting: its job resumes from what this one got through.
        let newer = lock(&job.slots)
            .map
            .get(&job.key)
            .is_none_or(|slot| slot.gen_ != gen_);
        stale.set(newer);
        newer
    };
    let done = Arc::new(highlight(set, table, &src, prev.as_deref(), &mut stop));
    let mut s = lock(&job.slots);
    if let Some(slot) = s.map.get_mut(&job.key) {
        // A result abandoned for a newer text only replaces a shorter one.
        let keep = stale.get()
            && slot
                .result
                .as_ref()
                .is_some_and(|(_, r)| r.lines.len() >= done.lines.len());
        if !keep {
            slot.result = Some((gen_, done));
        }
    }
}

/// A highlight handed to a drawing pass.
#[derive(Clone)]
pub struct Hl {
    spans: Arc<Spans>,
    /// Parsed from the very text asked for: its lines need no check against what is drawn.
    exact: bool,
}

impl Hl {
    /// How many lines of the very text asked for are parsed; `None` for an older result.
    pub fn parsed(&self) -> Option<usize> {
        self.exact.then_some(self.spans.lines.len())
    }

    /// The tokens of line `i` of the text, `text` being what is drawn for it (`None`: plain — the
    /// line is past the parsed range, or this is an older result and the line changed since).
    pub fn line(&self, i: usize, text: &str) -> Option<&[Span]> {
        if self.exact {
            self.spans.lines.get(i).map(|l| &l.spans[..])
        } else {
            self.spans.line(i, text)
        }
    }
}

/// Highlight results of one chat view, by the caller's key (a node id and, for several blocks in
/// one node, a suffix).
#[derive(Default, Clone)]
pub struct Cache {
    slots: Arc<Mutex<Slots>>,
}

impl Cache {
    /// The latest highlight available for `key`, asking the worker for generation `gen_` of it when
    /// that was not asked yet (`source` runs then and only then). `None` until a first result.
    pub(crate) fn get(
        &self,
        ctx: &Runtime,
        key: &str,
        gen_: u64,
        source: impl FnOnce() -> Source,
    ) -> Option<Hl> {
        self.file(ctx, key, gen_, || {
            let mut source = source();
            if let Lines::Own(lines) = &mut source.lines {
                lines.truncate(MAX_LINES);
            }
            source
        })
    }

    /// [`Self::get`] for a whole file. The worker stops after a while: the next generation of the
    /// same text goes on from there ([`Hl::parsed`]).
    pub(crate) fn file(
        &self,
        ctx: &Runtime,
        key: &str,
        gen_: u64,
        source: impl FnOnce() -> Source,
    ) -> Option<Hl> {
        let mut s = lock(&self.slots);
        let frame = ctx.frame_nr();
        if let Some(slot) = s.map.get_mut(key) {
            slot.used = frame;
            if slot.gen_ == gen_ {
                return slot.hl();
            }
        } else {
            s.make_room(frame);
        }
        let src = source();
        let slot = s.map.entry(key.to_owned()).or_insert(Slot {
            gen_,
            used: frame,
            want: None,
            result: None,
            queued: false,
        });
        slot.gen_ = gen_;
        slot.want = Some(src);
        let result = slot.hl();
        if !slot.queued {
            match queue() {
                Some(tx) => {
                    slot.queued = true;
                    let job = Job {
                        slots: Arc::clone(&self.slots),
                        key: key.to_owned(),
                        ctx: ctx.clone(),
                    };
                    if tx.send(job).is_err() {
                        slot.queued = false;
                        slot.want = None;
                    }
                }
                None => slot.want = None,
            }
        }
        result
    }

    /// Slots held.
    #[cfg(test)]
    fn len(&self) -> usize {
        lock(&self.slots).map.len()
    }
}

/// A [`Source`] of `text`'s lines (one fresh parse).
#[cfg(test)]
fn source_of_text(lang: &str, path: &str, text: &str) -> Source {
    Source {
        lang: lang.to_owned(),
        path: path.to_owned(),
        lines: text.split('\n').map(str::to_owned).collect(),
        resets: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> SyntaxSet {
        two_face::syntax::extra_newlines()
    }

    fn run_on(src: &Source, prev: Option<&Spans>) -> Spans {
        highlight(&set(), &Table::new(), src, prev, &mut || false)
    }

    fn toks(lang: &str, text: &str) -> Vec<(String, Tok)> {
        let src = source_of_text(lang, "", text);
        let s = run_on(&src, None);
        s.toks(0, text.split('\n').next().unwrap_or(""))
    }

    fn tok_of(v: &[(String, Tok)], word: &str) -> Tok {
        v.iter()
            .find(|(t, _)| t.trim() == word)
            .map_or(Tok::Plain, |(_, k)| *k)
    }

    #[test]
    fn rust_tokens_get_their_semantic_class() {
        let v = toks(
            "rust",
            "pub fn go(x: u32) -> String { let s = \"a\"; // note",
        );
        assert_eq!(tok_of(&v, "fn"), Tok::Keyword);
        assert_eq!(tok_of(&v, "go"), Tok::Func);
        assert_eq!(
            tok_of(&v, "u32"),
            Tok::Type,
            "a primitive named by storage.type"
        );
        assert_eq!(tok_of(&v, "let"), Tok::Keyword);
        assert_eq!(tok_of(&v, "\"a\""), Tok::Str);
        assert!(
            v.iter()
                .any(|(t, k)| t.contains("note") && *k == Tok::Comment)
        );
        assert_eq!(tok_of(&v, "->"), Tok::Punct);
    }

    #[test]
    fn bash_commands_and_options_are_told_apart() {
        let v = toks("bash", "grep -rn \"x $HOME\" src | wc -l");
        assert_eq!(tok_of(&v, "grep"), Tok::Func);
        assert!(v.iter().any(|(t, k)| t.contains("rn") && *k == Tok::Attr));
        assert!(v.iter().any(|(t, k)| t.contains("x ") && *k == Tok::Str));
        assert_eq!(tok_of(&v, "|"), Tok::Operator);
    }

    #[test]
    fn json_keys_differ_from_string_values() {
        let v = toks("json", "{\"k\": \"v\", \"n\": 12, \"b\": true}");
        assert_eq!(tok_of(&v, "\"k\""), Tok::Key);
        assert_eq!(tok_of(&v, "\"v\""), Tok::Str);
        assert_eq!(tok_of(&v, "12"), Tok::Number);
        assert_eq!(tok_of(&v, "true"), Tok::Const);
    }

    #[test]
    fn unknown_language_falls_back_to_plain() {
        for (lang, path) in [
            ("klingon", ""),
            ("", ""),
            ("text", "notes.txt"),
            ("", "data.unknownext"),
        ] {
            let src = source_of_text(lang, path, "let x = 1;\nfn y() {}");
            let s = run_on(&src, None);
            assert!(s.is_plain(), "{lang:?} {path:?}");
            assert!(s.line(0, "let x = 1;").is_none());
        }
    }

    #[test]
    fn the_language_comes_from_the_tag_else_the_path() {
        let set = set();
        let name = |l: &str, p: &str| resolve(&set, l, p).map(|s| s.name.clone());
        assert_eq!(name("rust", "").as_deref(), Some("Rust"));
        assert_eq!(name("rs,no_run", "").as_deref(), Some("Rust"));
        assert_eq!(name("", "src/main.rs").as_deref(), Some("Rust"));
        assert_eq!(name("", "C:\\x\\a.py").as_deref(), Some("Python"));
        assert_eq!(name("typescript", "").as_deref(), Some("TypeScript"));
        assert_eq!(name("ts", "").as_deref(), Some("TypeScript"));
        assert_eq!(name("", "src/app.tsx").as_deref(), Some("TypeScriptReact"));
        assert_eq!(name("javascript", "").as_deref(), Some("JavaScript"));
        assert_eq!(name("toml", "").as_deref(), Some("TOML"));
        assert_eq!(name("", "Cargo.toml").as_deref(), Some("TOML"));
        assert_eq!(name("sh", "").as_deref(), Some("Bourne Again Shell (bash)"));
        assert_eq!(name("", "Makefile").as_deref(), Some("Makefile"));
        // The tag wins over the path.
        assert_eq!(name("python", "a.rs").as_deref(), Some("Python"));
        assert_eq!(name("", "README"), None);
    }

    #[test]
    fn a_stale_line_is_not_coloured() {
        let src = source_of_text("rust", "", "let a = 1;");
        let s = run_on(&src, None);
        assert!(s.line(0, "let a = 1;").is_some());
        assert!(s.line(0, "let a = 2;").is_none());
        assert!(s.line(1, "").is_none());
    }

    #[test]
    fn an_appended_text_resumes_and_matches_a_fresh_parse() {
        let mut lines: Vec<String> = (0..100)
            .map(|i| {
                if i == 40 {
                    "/* a block".to_owned()
                } else if i == 45 {
                    "still */ let k = 1;".to_owned()
                } else {
                    format!("let v{i} = \"s\";")
                }
            })
            .collect();
        let mk = |lines: &[String]| Source {
            lang: "rust".into(),
            path: String::new(),
            lines: Lines::Own(lines.to_vec()),
            resets: Vec::new(),
        };
        let set = set();
        let table = Table::new();
        let first = highlight(&set, &table, &mk(&lines), None, &mut || false);
        assert!(first.cps.len() >= 3);
        // Grow the tail and rewrite a line after the last checkpoint but one.
        lines.push("let tail = 3;".into());
        lines[70] = "fn changed() {}".into();
        let src = mk(&lines);
        let resumed = highlight(&set, &table, &src, Some(&first), &mut || false);
        let fresh = highlight(&set, &table, &src, None, &mut || false);
        assert_eq!(resumed.lines.len(), fresh.lines.len());
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(resumed.toks(i, line), fresh.toks(i, line), "line {i}");
        }
        // The block comment state at line 41 survived the resume.
        assert_eq!(resumed.toks(41, &lines[41]), fresh.toks(41, &lines[41]));
    }

    #[test]
    fn a_dropped_reset_at_a_checkpoint_line_resumes_from_the_state_before_it() {
        let mut lines: Vec<String> = (0..100).map(|i| format!("let v{i} = 1;")).collect();
        lines[60] = "/* a comment".into();
        lines[70] = "closed */".into();
        let mk = |resets: Vec<u32>| Source {
            lang: "rust".into(),
            path: String::new(),
            lines: Lines::Own(lines.clone()),
            resets,
        };
        let set = set();
        let table = Table::new();
        // The first parse restarts at line 64 (a checkpoint line); the second does not, so line
        // 64 is still inside the comment.
        let first = highlight(&set, &table, &mk(vec![64]), None, &mut || false);
        let src = mk(Vec::new());
        let resumed = highlight(&set, &table, &src, Some(&first), &mut || false);
        let fresh = highlight(&set, &table, &src, None, &mut || false);
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(resumed.toks(i, line), fresh.toks(i, line), "line {i}");
        }
        assert_eq!(
            fresh.toks(64, &lines[64]).first().map(|t| t.1),
            Some(Tok::Comment)
        );
    }

    #[test]
    fn a_stopped_parse_keeps_its_lines_and_the_next_one_finishes_it() {
        let lines: Vec<String> = (0..100).map(|i| format!("let v{i} = \"s\";")).collect();
        let src = Source {
            lang: "rust".into(),
            path: String::new(),
            lines: Lines::Own(lines.clone()),
            resets: Vec::new(),
        };
        let set = set();
        let table = Table::new();
        let mut asked = 0;
        let part = highlight(&set, &table, &src, None, &mut || {
            asked += 1;
            asked >= 2
        });
        // Stopped at the second checkpoint after the start: lines 0..64 are done.
        assert_eq!(part.lines.len(), 64);
        assert!(part.line(63, &lines[63]).is_some());
        assert!(part.line(64, &lines[64]).is_none());
        let done = highlight(&set, &table, &src, Some(&part), &mut || false);
        let fresh = highlight(&set, &table, &src, None, &mut || false);
        assert_eq!(done.lines.len(), 100);
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(done.toks(i, line), fresh.toks(i, line), "line {i}");
        }
    }

    #[test]
    fn a_line_past_the_byte_limit_stays_plain() {
        let long = format!("let s = \"{}\";", "x".repeat(MAX_LINE_BYTES));
        let src = Source {
            lang: "rust".into(),
            path: String::new(),
            lines: Lines::Own(vec![long.clone(), "let a = 1;".into()]),
            resets: Vec::new(),
        };
        let s = run_on(&src, None);
        assert!(s.line(0, &long).is_some_and(<[Span]>::is_empty));
        assert!(s.line(1, "let a = 1;").is_some_and(|l| !l.is_empty()));
    }

    fn plain_source() -> Source {
        Source {
            lang: String::new(),
            path: String::new(),
            lines: Lines::Own(vec!["x".into()]),
            resets: Vec::new(),
        }
    }

    #[test]
    fn a_frame_that_draws_more_blocks_than_slots_keeps_them_all() {
        let ctx = Runtime::new(|_| {});
        let cache = Cache::default();
        let n = MAX_SLOTS + 30;
        ctx.begin_frame();
        for k in 0..n {
            cache.get(&ctx, &format!("k{k}"), 1, plain_source);
        }
        assert_eq!(cache.len(), n, "nothing the frame asked for is evicted");
        // Later frames draw a few of them and a new one: the idle ones make room.
        ctx.begin_frame();
        cache.get(&ctx, "k0", 1, plain_source);
        cache.get(&ctx, "new", 1, plain_source);
        assert!(cache.len() <= MAX_SLOTS, "{}", cache.len());
        let s = lock(&cache.slots);
        assert!(s.map.contains_key("k0") && s.map.contains_key("new"));
    }

    #[test]
    fn a_new_generation_returns_the_old_result_checked_per_line_until_its_own_lands() {
        let ctx = Runtime::new(|_| {});
        let cache = Cache::default();
        let src = |text: &str| source_of_text("rust", "", text);
        let wait = |gen_: u64, text: &str| {
            for _ in 0..400 {
                let got = cache.get(&ctx, "k", gen_, || src(text));
                if let Some(h) = got.filter(|h| h.exact) {
                    return h;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("no result for generation {gen_}");
        };
        let first = wait(1, "let a = 1;");
        assert!(first.line(0, "let a = 1;").is_some());
        // Generation 2 is not parsed yet: the answer is generation 1's, and a line whose text
        // changed gets no colour from it.
        let old = cache.get(&ctx, "k", 2, || src("let a = 2;"));
        if let Some(old) = old.filter(|h| !h.exact) {
            assert!(old.line(0, "let a = 2;").is_none());
            assert!(old.line(0, "let a = 1;").is_some());
        }
        let second = wait(2, "let a = 2;");
        assert!(second.line(0, "let a = 2;").is_some());
    }

    #[test]
    fn operators_spelt_as_words_are_keywords() {
        let rs = toks("rust", "for i in 0..n { let b = a as u8; }");
        assert_eq!(tok_of(&rs, "in"), Tok::Keyword, "{rs:?}");
        assert_eq!(tok_of(&rs, "as"), Tok::Keyword, "{rs:?}");
        let py = toks("py", "if a and not b: pass");
        assert_eq!(tok_of(&py, "and"), Tok::Keyword, "{py:?}");
        let js = toks("js", "x instanceof Y");
        assert_eq!(tok_of(&js, "instanceof"), Tok::Keyword, "{js:?}");
        // Symbol operators stay operators.
        let ops = toks("rust", "a == b && c");
        assert_eq!(tok_of(&ops, "=="), Tok::Operator, "{ops:?}");
    }

    #[test]
    fn typescript_and_toml_have_their_own_grammars() {
        let ts = toks("ts", "export const n: number = 42; // c");
        assert_eq!(tok_of(&ts, "export"), Tok::Keyword, "{ts:?}");
        assert_eq!(tok_of(&ts, "number"), Tok::Type, "{ts:?}");
        assert_eq!(tok_of(&ts, "42"), Tok::Number, "{ts:?}");
        // Only the TypeScript grammar knows type annotations of an interface.
        let iface = toks("tsx", "interface Props { id: string }");
        assert_eq!(tok_of(&iface, "interface"), Tok::Keyword, "{iface:?}");
        let toml = toks("toml", "version = \"1.2\" # note");
        assert_eq!(tok_of(&toml, "version"), Tok::Key, "{toml:?}");
        assert!(
            toml.iter()
                .any(|(t, k)| t.contains("1.2") && *k == Tok::Str),
            "{toml:?}"
        );
        assert!(
            toml.iter()
                .any(|(t, k)| t.contains("note") && *k == Tok::Comment),
            "{toml:?}"
        );
        let head = toks("toml", "[dependencies]");
        assert_eq!(tok_of(&head, "dependencies"), Tok::Func, "{head:?}");
    }

    #[test]
    fn a_diff_fence_colours_added_and_removed_lines() {
        let del = toks("diff", "-let a = 1;");
        let add = toks("diff", "+let a = 2;");
        assert!(
            del.iter()
                .any(|(t, k)| t.contains("let a") && *k == Tok::Tag),
            "{del:?}"
        );
        assert!(
            add.iter()
                .any(|(t, k)| t.contains("let a") && *k == Tok::Str),
            "{add:?}"
        );
    }

    #[test]
    fn a_reset_starts_the_parse_over() {
        let src = Source {
            lang: "rust".into(),
            path: String::new(),
            lines: Lines::Own(vec!["/* open".into(), "let x = 1;".into()]),
            resets: vec![1],
        };
        let s = run_on(&src, None);
        // Without the reset line 1 would be inside the comment.
        assert!(
            s.toks(1, "let x = 1;")
                .iter()
                .any(|(_, k)| *k == Tok::Keyword)
        );
    }
}
