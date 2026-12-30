//! treeSitterSyntaxTokenBackend.ts and treeSitterTokenizationImpl.ts: a document's tokens from a tree-sitter
//! grammar. The tree parses and is queried on the background executor over a mirror of the document's text; the
//! offset token store lives with the model on the main thread, which takes a job's tokens only while the model
//! is still at the version they were made for (docs/tree-sitter.md "In the app").

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use textmate::{ScopeStack, StandardTokenType, Token};
use treesitter::tree_sitter::Point;
use treesitter::{ContentChange, EndOffsetAndScopes, EndOffsetToken, OffsetRange, ParsedTree, RangeWithOffsets, TextBuffer, TextRange, TextSource, TokenQuality, TokensUpdate, TreeParseUpdate, TreeSitterTokens, TreeSitterTree, chunk_range_changes, needs_refresh_changes, point_after, range_tokens_as_updates};

use crate::languages::TreeSitterGrammar;

/// Tells the backends of one document apart: a job of a backend swapped out since ends its loop.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The document's text as the background reads it, kept up to date from the edits the main thread queues, as
/// mirrorTextModel.ts keeps a worker's copy: built once, then changed by each edit, never copied whole again. Lines
/// end in `\n` whatever the document's line ending, so an end-of-line change leaves it as it is.
pub struct MirrorText {
    pub text: TextBuffer,
    /// The model version the text is of, as the backend counts it.
    version: u64,
}

impl MirrorText {
    pub fn new(lines: &[String]) -> Self {
        MirrorText { text: TextBuffer::new(lines.join("\n")), version: 1 }
    }

    /// The edits up to `version`, in order.
    fn apply_edits(&mut self, edits: &[ContentChange], version: u64) {
        for edit in edits {
            self.text.apply(edit);
        }
        self.version = version;
    }
}

/// The tree of one model version with its text, the backend's mirror, read on the background: the published tree
/// while the mirror holds its version, a parse of the mirror when it holds the version and no tree is published,
/// else the tree once the background publishes it. Nothing once the mirror moved on to a newer version.
pub struct TreeText {
    grammar: Arc<TreeSitterGrammar>,
    mirror: Arc<Mutex<MirrorText>>,
    published: Option<Arc<ParsedTree>>,
    publication: Option<futures::channel::oneshot::Receiver<Arc<ParsedTree>>>,
    version: u64,
}

impl TreeText {
    pub async fn read<R>(mut self, read: impl Fn(&ParsedTree, &MirrorText) -> R) -> Option<R> {
        {
            let mirror = lock(&self.mirror);
            if mirror.version == self.version {
                let parsed = match self.published.take() {
                    Some(parsed) => parsed,
                    None => {
                        let tree = TreeSitterTree::new(self.grammar.load().ok()?, self.version).ok()?;
                        tree.parse(&mirror.text, self.version).ok()??.tree
                    }
                };
                return Some(read(&parsed, &mirror));
            }
            if mirror.version > self.version {
                return None;
            }
        }
        let parsed = self.publication.take()?.await.ok()?;
        let mirror = lock(&self.mirror);
        (mirror.version == self.version && parsed.version_id() == self.version).then(|| read(&parsed, &mirror))
    }
}

/// The model's lines as the tree reads them, joined by `\n`, each line's start found when a read first reaches it: the
/// text of a tree of the model's version on the main thread, without the background's mirror.
pub struct LinesText<'a> {
    lines: &'a [String],
    starts: std::cell::RefCell<Vec<usize>>,
}

impl<'a> LinesText<'a> {
    pub fn new(lines: &'a [String]) -> Self {
        LinesText { lines, starts: std::cell::RefCell::new(vec![0]) }
    }

    /// The start of each line up to the one holding `offset`, and that line.
    fn row_of(&self, offset: usize) -> (usize, usize) {
        let mut starts = self.starts.borrow_mut();
        while starts.len() < self.lines.len() && *starts.last().expect("line 0 starts at 0") <= offset {
            let row = starts.len() - 1;
            let next = starts[row] + self.lines[row].len() + 1;
            starts.push(next);
        }
        let row = starts.partition_point(|&start| start <= offset) - 1;
        (row, starts[row])
    }

    fn start(&self, row: usize) -> usize {
        let mut starts = self.starts.borrow_mut();
        while starts.len() <= row {
            let previous = starts.len() - 1;
            let next = starts[previous] + self.lines[previous].len() + 1;
            starts.push(next);
        }
        starts[row]
    }
}

impl TextSource for LinesText<'_> {
    fn len(&self) -> usize {
        self.start(self.lines.len() - 1) + self.lines[self.lines.len() - 1].len()
    }

    fn line_count(&self) -> usize {
        self.lines.len()
    }

    fn line_length(&self, row: usize) -> usize {
        self.lines[row].len()
    }

    fn line_content(&self, row: usize) -> &str {
        &self.lines[row]
    }

    fn offset_at(&self, position: Point) -> usize {
        let row = position.row.min(self.lines.len() - 1);
        self.start(row) + position.column.min(self.lines[row].len())
    }

    fn position_at(&self, offset: usize) -> Point {
        let (row, start) = self.row_of(offset);
        Point::new(row, (offset - start).min(self.lines[row].len()))
    }

    fn chunk_at(&self, offset: usize) -> &[u8] {
        let (row, start) = self.row_of(offset);
        let line = self.lines[row].as_bytes();
        match offset - start {
            column if column < line.len() => &line[column..],
            column if column == line.len() && row + 1 < self.lines.len() => b"\n",
            _ => &[],
        }
    }

    fn eol(&self) -> &str {
        "\n"
    }
}

/// prefixSumComputer.ts `PrefixSumComputer` over the line lengths: each line's start offset in the mirror text,
/// computed up to the line asked for, so an edit costs a splice and the next read the lines up to it.
struct LineOffsets {
    lengths: Vec<usize>,
    starts: Vec<usize>,
    valid: usize,
}

impl LineOffsets {
    fn new(lines: &[String]) -> Self {
        LineOffsets { lengths: lines.iter().map(String::len).collect(), starts: vec![0; lines.len()], valid: 0 }
    }

    fn start(&mut self, line: usize) -> usize {
        while self.valid <= line {
            self.starts[self.valid] = match self.valid {
                0 => 0,
                previous => self.starts[previous - 1] + self.lengths[previous - 1] + 1,
            };
            self.valid += 1;
        }
        self.starts[line]
    }

    fn splice(&mut self, start: usize, end: usize, lengths: impl Iterator<Item = usize>) {
        self.lengths.splice(start..=end, lengths);
        self.starts.resize(self.lengths.len(), 0);
        self.valid = self.valid.min(start + 1);
    }
}

/// A token's scopes and whether its brackets pair: what upstream's `findMetadata` reads of a token in the model's
/// language.
type ScopeKey = (Vec<Arc<str>>, bool);

/// Tokens as end offsets and an index into their distinct scope keys, as the background hands them over.
pub struct ScopedTokens {
    keys: Vec<ScopeKey>,
    tokens: Vec<(usize, u32)>,
}

impl ScopedTokens {
    fn new(tokens: Vec<EndOffsetAndScopes>) -> Self {
        let mut ids: HashMap<ScopeKey, u32> = HashMap::new();
        let mut keys = Vec::new();
        let tokens = tokens
            .into_iter()
            .map(|token| {
                let key = (token.scopes, !token.bracket.is_empty());
                let id = *ids.entry(key).or_insert_with_key(|key| {
                    keys.push(key.clone());
                    keys.len() as u32 - 1
                });
                (token.end_offset, id)
            })
            .collect();
        ScopedTokens { keys, tokens }
    }
}

/// What a token id in the offset store stands for: the scope stack the theme styles, each scope in the model's
/// language as a TextMate stack's are, its standard type and whether its brackets pair.
struct ScopeSet {
    stack: Rc<ScopeStack>,
    token_type: StandardTokenType,
    balanced_brackets: bool,
}

/// The token ids of one document. Id 0 is the base scope alone, the token of text no capture covers. A theme
/// change needs nothing here: the style is looked up when a line is drawn.
struct ScopeSets {
    base_scope: std::borrow::Cow<'static, str>,
    language: Rc<str>,
    ids: HashMap<ScopeKey, u32>,
    sets: Vec<ScopeSet>,
}

impl ScopeSets {
    fn new(grammar: &TreeSitterGrammar) -> Self {
        let mut sets = ScopeSets { base_scope: grammar.zed.as_ref().map_or_else(|| treesitter::base_scope(&grammar.language_id).into(), |zed| zed.scope.clone().into()), language: Rc::from(grammar.language_id.as_str()), ids: HashMap::new(), sets: Vec::new() };
        sets.intern(&(Vec::new(), false));
        sets
    }

    fn intern(&mut self, key: &ScopeKey) -> u32 {
        if let Some(&id) = self.ids.get(key) {
            return id;
        }
        let (scopes, bracket) = key;
        let names: Vec<&str> = if scopes.is_empty() { vec![&self.base_scope] } else { scopes.iter().map(|scope| &**scope).collect() };
        let mut stack: Option<Rc<ScopeStack>> = None;
        for name in names {
            stack = Some(Rc::new(ScopeStack { parent: stack, scope_name: name.to_string(), language: Some(self.language.clone()), token_type: None }));
        }
        let token_type = scopes.last().map_or(StandardTokenType::Other, |scope| standard_token_type(scope));
        let id = self.sets.len() as u32;
        self.sets.push(ScopeSet { stack: stack.expect("a scope at least"), token_type, balanced_brackets: *bracket });
        self.ids.insert(key.clone(), id);
        id
    }

    fn end_offset_tokens(&mut self, scoped: &ScopedTokens) -> Vec<EndOffsetToken> {
        let ids: Vec<u32> = scoped.keys.iter().map(|key| self.intern(key)).collect();
        scoped.tokens.iter().map(|&(end_offset, local)| EndOffsetToken { end_offset, metadata: ids[local as usize] }).collect()
    }
}

/// tokenization.ts `toStandardTokenType` (`STANDARD_TOKEN_TYPE_REGEXP`): the first of `comment`, `string`, `regex`,
/// `regexp` that stands as a whole word.
fn standard_token_type(scope: &str) -> StandardTokenType {
    let bytes = scope.as_bytes();
    let is_word = |index: usize| bytes.get(index).is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
    for start in (0..bytes.len()).filter(|&start| start == 0 || !is_word(start - 1)) {
        for (word, token_type) in [("comment", StandardTokenType::Comment), ("string", StandardTokenType::String), ("regexp", StandardTokenType::RegEx), ("regex", StandardTokenType::RegEx)] {
            if scope[start..].starts_with(word) && !is_word(start + word.len()) {
                return token_type;
            }
        }
    }
    StandardTokenType::Other
}

/// One edit as offsets: where it starts, how much it removed and how much it inserted.
#[derive(Clone, Copy)]
struct Shift {
    offset: usize,
    removed: usize,
    inserted: usize,
}

impl Shift {
    /// An offset of the text before the edit in the text after it; one inside the removed text goes to the end of
    /// the inserted one.
    fn map(self, offset: usize) -> usize {
        if offset <= self.offset {
            offset
        } else if offset >= self.offset + self.removed {
            offset - self.removed + self.inserted
        } else {
            self.offset + self.inserted
        }
    }
}

/// The work of one step of a document's tokenization, run on the background executor.
pub struct TreeSitterJob {
    id: u64,
    mirror: Arc<Mutex<MirrorText>>,
    version: u64,
    viewport: Option<(usize, usize)>,
    work: Work,
    /// The tree the last parse replaced: freeing it takes 2 to 3 ms on a 52,000-line file, so a job does it.
    retired: Option<Arc<ParsedTree>>,
}

enum Work {
    /// `TreeSitterTree`'s creation with its grammar, and `_parseAndTokenizeViewPort`'s guess for the lines in view.
    Start { edits: Vec<ContentChange>, grammar: Arc<TreeSitterGrammar> },
    /// `_parseAndTokenizeViewPort` for lines that came into view without tokens before the accurate ones.
    Guess { edits: Vec<ContentChange>, tree: Arc<TreeSitterTree> },
    /// `handleContentChange`'s parse, then `_handleTreeUpdate` of the ranges it changed.
    Parse { edits: Vec<ContentChange>, tree: Arc<TreeSitterTree> },
    /// `_updateTreeForRanges`: the next chunk.
    Tokenize { chunks: Vec<RangeWithOffsets>, parsed: Arc<ParsedTree> },
    /// `_refreshNeedsRefresh`: the ranges whose tokens are not accurate, chunked.
    Refresh { needs_refresh: Vec<OffsetRange>, parsed: Arc<ParsedTree> },
}

pub struct TreeSitterResult {
    id: u64,
    version: u64,
    outcome: Outcome,
}

enum Outcome {
    /// The grammar did not load or a parse failed with no newer edit: the backend gives no tokens from then on.
    Failed(String),
    Started(Arc<TreeSitterTree>, Option<Guess>),
    Guessed(Option<Guess>),
    Parsed { update: Option<TreeParseUpdate>, chunk: Option<Chunk>, rest: Vec<RangeWithOffsets> },
    Tokenized { chunk: Option<Chunk>, rest: Vec<RangeWithOffsets> },
}

struct Guess {
    end_offset: usize,
    rows: (usize, usize),
    start_offset: usize,
    tokens: ScopedTokens,
}

struct Chunk {
    range: RangeWithOffsets,
    tokens: Option<ScopedTokens>,
}

fn lock(mirror: &Mutex<MirrorText>) -> std::sync::MutexGuard<'_, MirrorText> {
    mirror.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TreeSitterJob {
    pub fn run(self) -> TreeSitterResult {
        let TreeSitterJob { id, mirror, version, viewport, work, retired } = self;
        drop(retired);
        let mut mirror = lock(&mirror);
        let outcome = match work {
            Work::Start { edits, grammar } => {
                mirror.apply_edits(&edits, version);
                match start(&grammar, &mirror, version, viewport) {
                    Ok((tree, guess)) => Outcome::Started(tree, guess),
                    Err(error) => Outcome::Failed(error),
                }
            }
            Work::Guess { edits, tree } => {
                mirror.apply_edits(&edits, version);
                Outcome::Guessed(viewport.and_then(|viewport| guess(&tree, &mirror.text, viewport)))
            }
            Work::Parse { edits, tree } => {
                mirror.apply_edits(&edits, version);
                match tree.parse(&mirror.text, version) {
                    Ok(update) => parsed(update, &mirror.text, viewport),
                    Err(error) => Outcome::Failed(error.to_string()),
                }
            }
            Work::Tokenize { chunks, parsed } => {
                let (chunk, rest) = tokenize_next(&parsed, &mirror.text, chunks, viewport);
                Outcome::Tokenized { chunk, rest }
            }
            Work::Refresh { needs_refresh, parsed } => {
                let chunks = chunk_range_changes(&needs_refresh_changes(&needs_refresh, &mirror.text), &mirror.text);
                let (chunk, rest) = tokenize_next(&parsed, &mirror.text, chunks, viewport);
                Outcome::Tokenized { chunk, rest }
            }
        };
        TreeSitterResult { id, version, outcome }
    }
}

fn start(grammar: &TreeSitterGrammar, mirror: &MirrorText, version: u64, viewport: Option<(usize, usize)>) -> Result<(Arc<TreeSitterTree>, Option<Guess>), String> {
    let tree = Arc::new(TreeSitterTree::new(grammar.load()?, version).map_err(|error| error.to_string())?);
    let guess = viewport.and_then(|viewport| guess(&tree, &mirror.text, viewport));
    Ok((tree, guess))
}

/// `_parseAndTokenizeViewPort`'s guess: the lines `first..=last` tokenized from a throwaway parse.
fn guess(tree: &TreeSitterTree, mirror: &TextBuffer, (first, last): (usize, usize)) -> Option<Guess> {
    let last = last.min(mirror.line_count() - 1);
    if first > last {
        return None;
    }
    let start_offset = mirror.offset_at(Point::new(first, 0));
    let end_offset = mirror.offset_at(Point::new(last, mirror.line_length(last)));
    let guessed = tree.force_parse_and_tokenize_content(mirror, first, &mirror.text()[start_offset..end_offset])?;
    Some(Guess { end_offset, rows: (first, last), start_offset, tokens: ScopedTokens::new(guessed.tokens) })
}

/// A parse's outcome: its changed ranges cut into chunks, the one in view tokenized first.
fn parsed(update: Option<TreeParseUpdate>, mirror: &TextBuffer, viewport: Option<(usize, usize)>) -> Outcome {
    let (chunk, rest) = match &update {
        Some(update) => tokenize_next(&update.tree, mirror, chunk_range_changes(&update.ranges, mirror), viewport),
        None => (None, Vec::new()),
    };
    Outcome::Parsed { update, chunk, rest }
}

/// The tokens of the first chunk in view, else of the first chunk, and the chunks left.
fn tokenize_next(parsed: &ParsedTree, mirror: &TextBuffer, mut chunks: Vec<RangeWithOffsets>, viewport: Option<(usize, usize)>) -> (Option<Chunk>, Vec<RangeWithOffsets>) {
    if chunks.is_empty() {
        return (None, chunks);
    }
    let in_view = viewport.and_then(|(first, last)| chunks.iter().position(|chunk| chunk.range.start.row <= last && chunk.range.end.row >= first));
    let range = chunks.remove(in_view.unwrap_or(0));
    let tokens = parsed.tokenize(mirror, range.range, range.start_offset, range.end_offset).map(ScopedTokens::new);
    (Some(Chunk { range, tokens }), chunks)
}

/// The tree-sitter half of a document's `Tokenization`: the tree, the offset token store and the job loop's state.
pub struct TreeSitterBackend {
    id: u64,
    pub(super) grammar: Arc<TreeSitterGrammar>,
    tree_waiters: Vec<futures::channel::oneshot::Sender<Arc<ParsedTree>>>,
    mirror: Arc<Mutex<MirrorText>>,
    offsets: LineOffsets,
    tokens: TreeSitterTokens,
    scope_sets: ScopeSets,
    text_length: usize,
    /// The model's version as the backend counts it: one per edit.
    version: u64,
    tree: Option<Arc<TreeSitterTree>>,
    started: bool,
    /// The last parse taken, and the version it is of.
    parsed: Option<(u64, Arc<ParsedTree>)>,
    /// The tree `parsed` replaced, until the next job takes it.
    retired: Option<Arc<ParsedTree>>,
    chunks: Vec<RangeWithOffsets>,
    /// The version whose stale ranges were tokenized again: once per version.
    refreshed: Option<u64>,
    /// Edits not yet handed to the background, which applies them to the mirror.
    pending: Vec<(u64, ContentChange)>,
    /// The edits since the last result, to move a stale parse's changed ranges to the current text.
    shifts: Vec<(u64, Shift)>,
    viewport: Option<(usize, usize)>,
    /// The lines in view came there without tokens of a guess at least, and wait for one.
    guess_wanted: bool,
    running: bool,
    /// `BackgroundTokenizationState.Completed`: every chunk of a parse was tokenized once.
    completed: bool,
    /// The document's line count disagreed with the backend's, reported once.
    desynced: bool,
    error: Option<String>,
}

/// What a result changed: the lines whose tokens are new.
#[derive(Default)]
pub struct Accepted {
    pub rows: Vec<(usize, usize)>,
    /// The result belongs to this backend; the loop goes on.
    pub current: bool,
}

impl TreeSitterBackend {
    /// The one copy of the document's text the backend makes, into its mirror.
    pub fn new(grammar: Arc<TreeSitterGrammar>, lines: &[String]) -> Self {
        let mirror = MirrorText::new(lines);
        let text_length = mirror.text.len();
        TreeSitterBackend {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            tree_waiters: Vec::new(),
            scope_sets: ScopeSets::new(&grammar),
            grammar,
            mirror: Arc::new(Mutex::new(mirror)),
            offsets: LineOffsets::new(lines),
            tokens: TreeSitterTokens::new(text_length, 1, 0),
            text_length,
            version: 1,
            tree: None,
            started: false,
            parsed: None,
            retired: None,
            chunks: Vec::new(),
            refreshed: None,
            pending: Vec::new(),
            shifts: Vec::new(),
            viewport: None,
            guess_wanted: false,
            running: false,
            completed: false,
            desynced: false,
            error: None,
        }
    }

    /// A backend of the same grammar over `lines` from scratch: `resetTokenization`.
    pub fn restart(&mut self, lines: &[String]) {
        *self = TreeSitterBackend::new(self.grammar.clone(), lines);
    }

    /// Whether the document has the line count the backend's edits gave it. Every edit reaches the backend, so a
    /// difference is a bug: it is reported once, and the backend's tokens are not read while it lasts.
    pub fn in_sync(&mut self, line_count: usize) -> bool {
        let backend_line_count = self.offsets.lengths.len();
        if backend_line_count == line_count {
            return true;
        }
        if !self.desynced {
            self.desynced = true;
            eprintln!("[tree-sitter] the document has {line_count} lines and its tokens {backend_line_count}; an edit did not reach the tokens");
        }
        false
    }

    pub fn completed(&self) -> bool {
        self.completed
    }

    /// The tree the background published last while it is of the model's version, which the model's lines are
    /// then the text of.
    pub fn published_tree(&self) -> Option<Arc<ParsedTree>> {
        self.tree.as_ref()?.parsed().filter(|parsed| parsed.version_id() == self.version)
    }

    /// The tree of the model's version with its text, for a reader on the background.
    pub fn tree_text(&mut self) -> TreeText {
        let published = self.published_tree();
        let publication = (published.is_none() && self.error.is_none()).then(|| {
            let (sender, receiver) = futures::channel::oneshot::channel();
            self.tree_waiters.push(sender);
            receiver
        });
        TreeText { grammar: self.grammar.clone(), mirror: self.mirror.clone(), published, publication, version: self.version }
    }

    /// `handleContentChanged` of the token store and `handleContentChange` of the tree for one edit at byte
    /// `start_byte` of line `start_line` that replaced `removed` by `inserted` (both joined by `\n`); `lines` are the
    /// lines after it.
    pub fn accept_edit(&mut self, lines: &[String], start_line: usize, start_byte: usize, removed: &str, inserted: &str) {
        let range_offset = self.offsets.start(start_line) + start_byte;
        let start = Point::new(start_line, start_byte);
        let change = ContentChange { range: TextRange::new(start, point_after(start, removed)), range_offset, range_length: removed.len(), text: inserted.to_string() };
        self.tree_waiters.clear();
        self.version += 1;
        self.text_length = self.text_length + inserted.len() - removed.len();
        self.tokens.handle_content_changed(std::slice::from_ref(&change), self.version, self.text_length);
        let end_line = start_line + removed.matches('\n').count();
        let new_line_count = inserted.matches('\n').count() + 1;
        self.offsets.splice(start_line, end_line, lines[start_line..start_line + new_line_count].iter().map(String::len));
        // A failed backend runs no step again: nothing would drain the edits queued below.
        if self.error.is_some() {
            return;
        }
        if let Some(tree) = &self.tree {
            tree.handle_content_change(std::slice::from_ref(&change), self.version);
        }
        self.shifts.push((self.version, Shift { offset: range_offset, removed: removed.len(), inserted: inserted.len() }));
        self.pending.push((self.version, change));
        self.chunks.clear();
    }

    /// `AttachedViewHandler`: the lines in view, which the guess and the chunks start with. Lines that come into
    /// view without the tokens of a guess at least get one (`_parseAndTokenizeViewPort`); `lines` is the document.
    pub fn set_viewport(&mut self, lines: &[String], first: usize, last: usize) {
        if self.viewport == Some((first, last)) {
            return;
        }
        self.viewport = Some((first, last));
        let last = last.min(lines.len().saturating_sub(1));
        if self.tree.is_none() || first > last || !self.in_sync(lines.len()) {
            return;
        }
        let start = self.offsets.start(first);
        let end = self.offsets.start(last) + lines[last].len();
        self.guess_wanted = !self.tokens.range_has_tokens(start, end, TokenQuality::ViewportGuess);
    }

    /// The lines in view, as the view last set them.
    pub fn viewport(&self) -> Option<(usize, usize)> {
        self.viewport
    }

    /// `getLineTokens` of line `line` of `text`: its tokens from the offset store.
    pub fn line_tokens(&mut self, text: &str, line: usize) -> Vec<Token> {
        let start = self.offsets.start(line);
        let raw = self.tokens.get_tokens(start, start + text.len());
        let mut tokens = Vec::with_capacity(raw.len() / 2);
        let mut last = 0;
        for pair in raw.chunks_exact(2) {
            let end = (pair[0] as usize).min(text.len());
            if end <= last {
                continue;
            }
            let set = &self.scope_sets.sets[pair[1] as usize];
            tokens.push(Token { start: last, end, scopes: set.stack.clone(), token_type: set.token_type, balanced_brackets: set.balanced_brackets });
            last = end;
        }
        tokens
    }

    /// `hasAccurateTokensForLine`.
    pub fn has_accurate_tokens(&mut self, line: usize, length: usize) -> bool {
        let start = self.offsets.start(line);
        self.tokens.has_tokens(Some((start, start + length)))
    }

    /// Whether a job is waiting and no loop runs it yet; true marks the loop running.
    pub fn begin(&mut self) -> bool {
        if self.running || self.error.is_some() {
            return false;
        }
        let waiting = match &self.tree {
            None => !self.started,
            Some(_) => self.guess_wanted || self.parsed.as_ref().is_none_or(|(version, _)| *version != self.version) || !self.chunks.is_empty() || self.refreshed != Some(self.version),
        };
        self.running = waiting;
        waiting
    }

    /// The next step of the loop, none when every token is accurate or a step runs; none ends the loop.
    pub fn next_job(&mut self) -> Option<TreeSitterJob> {
        let job = self.next_work().map(|work| TreeSitterJob { id: self.id, mirror: self.mirror.clone(), version: self.version, viewport: self.viewport, work, retired: self.retired.take() });
        self.running = job.is_some();
        job
    }

    fn next_work(&mut self) -> Option<Work> {
        if self.error.is_some() {
            return None;
        }
        let edits = |pending: &mut Vec<(u64, ContentChange)>| pending.drain(..).map(|(_, change)| change).collect();
        let Some(tree) = self.tree.clone() else {
            if self.started {
                return None;
            }
            self.started = true;
            return Some(Work::Start { edits: edits(&mut self.pending), grammar: self.grammar.clone() });
        };
        if std::mem::take(&mut self.guess_wanted) {
            return Some(Work::Guess { edits: edits(&mut self.pending), tree });
        }
        let parsed = match &self.parsed {
            Some((version, parsed)) if *version == self.version => parsed.clone(),
            _ => return Some(Work::Parse { edits: edits(&mut self.pending), tree }),
        };
        if !self.chunks.is_empty() {
            return Some(Work::Tokenize { chunks: std::mem::take(&mut self.chunks), parsed });
        }
        if self.refreshed != Some(self.version) {
            self.refreshed = Some(self.version);
            let needs_refresh = self.tokens.get_needs_refresh();
            if !needs_refresh.is_empty() {
                return Some(Work::Refresh { needs_refresh, parsed });
            }
        }
        self.completed = true;
        None
    }

    /// A job's result: taken only while the model is at the version it was made for; a stale parse's changed ranges
    /// are marked for the refresh, moved through the edits made since.
    pub fn accept(&mut self, result: TreeSitterResult) -> Accepted {
        let mut accepted = Accepted { current: result.id == self.id, ..Accepted::default() };
        if !accepted.current {
            return accepted;
        }
        let current = result.version == self.version;
        let since: Vec<Shift> = self.shifts.iter().filter(|(version, _)| *version > result.version).map(|(_, shift)| *shift).collect();
        self.shifts.retain(|(version, _)| *version > result.version);
        match result.outcome {
            Outcome::Failed(error) => {
                eprintln!("[tree-sitter] {}: {error}", self.grammar.language_id);
                self.tree_waiters.clear();
                self.error = Some(error);
                self.pending.clear();
                self.shifts.clear();
            }
            Outcome::Started(tree, guess) => {
                for (version, change) in &self.pending {
                    tree.handle_content_change(std::slice::from_ref(change), *version);
                }
                self.tree = Some(tree);
                if let Some(guess) = guess.filter(|_| current) {
                    accepted.rows.extend(self.apply_guess(guess, result.version));
                }
            }
            Outcome::Guessed(guess) => {
                if let Some(guess) = guess.filter(|_| current) {
                    accepted.rows.extend(self.apply_guess(guess, result.version));
                }
            }
            Outcome::Parsed { update, chunk, rest } => {
                let Some(update) = update else { return accepted };
                for range in &update.ranges {
                    let (start, end) = since.iter().fold((range.new_range_start_offset, range.new_range_end_offset), |(start, end), shift| (shift.map(start), shift.map(end)));
                    self.tokens.mark_for_refresh(start, end);
                }
                if current {
                    for waiter in self.tree_waiters.drain(..) {
                        let _ = waiter.send(update.tree.clone());
                    }
                    self.retired = self.parsed.replace((update.version_id, update.tree)).map(|(_, tree)| tree);
                    accepted.rows.extend(chunk.map(|chunk| self.apply_chunk(chunk, result.version)));
                    self.chunks = rest;
                }
            }
            Outcome::Tokenized { chunk, rest } => {
                if current {
                    accepted.rows.extend(chunk.map(|chunk| self.apply_chunk(chunk, result.version)));
                    self.chunks = rest;
                }
            }
        }
        accepted
    }

    fn apply_guess(&mut self, guess: Guess, version: u64) -> Option<(usize, usize)> {
        if self.tokens.range_has_tokens(guess.start_offset, guess.end_offset, TokenQuality::ViewportGuess) {
            return None;
        }
        let tokens = self.scope_sets.end_offset_tokens(&guess.tokens);
        let updates = range_tokens_as_updates(guess.start_offset, &tokens, None);
        let (first, last) = (updates.first()?, updates.last()?);
        let old_range_length = last.start_offset_inclusive + last.length - first.start_offset_inclusive;
        self.tokens.update_tokens_in_store(version, &[TokensUpdate { old_range_length: Some(old_range_length), new_tokens: updates }], TokenQuality::ViewportGuess);
        Some(guess.rows)
    }

    fn apply_chunk(&mut self, chunk: Chunk, version: u64) -> (usize, usize) {
        let tokens = chunk.tokens.map(|tokens| self.scope_sets.end_offset_tokens(&tokens)).unwrap_or_default();
        let new_tokens = range_tokens_as_updates(chunk.range.start_offset, &tokens, None);
        self.tokens.update_tokens_in_store(version, &[TokensUpdate { old_range_length: None, new_tokens }], TokenQuality::Accurate);
        (chunk.range.range.start.row, chunk.range.range.end.row)
    }
}

/// themes.test.contribution.ts `_treeSitterTokenize`: each leaf of the tree with the names of the captures over it,
/// joined by spaces, the leaves without text left out.
fn capture_leaves(parsed: &ParsedTree, text: &TextBuffer) -> Vec<(String, String)> {
    let mut leaves = Vec::new();
    let mut cursor = parsed.tree().walk();
    cursor.goto_first_child();
    let mut descend = true;
    while descend {
        let node = cursor.node();
        if node.child_count() == 0 {
            let range = TextRange::new(node.start_position(), node.end_position());
            let (start, end) = (node.start_byte(), node.end_byte());
            let overlapping = parsed.captures(text, range).into_iter().filter(|capture| capture.start_index < end && start < capture.end_index);
            let names: Vec<String> = overlapping.map(|capture| capture.name.to_string()).collect();
            let content = text.text()[node.start_byte()..node.end_byte()].replace('\r', "");
            if !content.is_empty() {
                leaves.push((content, names.join(" ")));
            }
            descend = loop {
                if cursor.goto_next_sibling() {
                    break true;
                }
                if !cursor.goto_parent() {
                    break false;
                }
            };
        } else {
            descend = cursor.goto_first_child();
        }
    }
    leaves
}

/// themes.test.contribution.ts `captureTreeSitterSyntaxTokens`: the leaves of `content` parsed by the tree-sitter
/// grammar `tree_sitter_grammar` gives `language`, each as `{ c, t, r }` with `r` the color of its captures in each of
/// `themes` explained by the rule that gives it; empty without a tree-sitter grammar.
pub fn capture_syntax_tokens(grammar: Option<Arc<TreeSitterGrammar>>, content: &str, themes: &[(String, crate::theme::Theme)]) -> Result<Vec<serde_json::Value>, String> {
    let Some(grammar) = grammar else { return Ok(Vec::new()) };
    let text = TextBuffer::new(content);
    let tree = TreeSitterTree::new(grammar.load()?, 1).map_err(|error| error.to_string())?;
    let parsed = tree.parse(&text, 1).map_err(|error| error.to_string())?.expect("no newer version").tree;
    let leaves = capture_leaves(&parsed, &text);
    Ok(leaves
        .into_iter()
        .map(|(text, names)| {
            let scopes = textmate::ScopeStack::from_names(&names.split(' ').collect::<Vec<_>>());
            let explanations: serde_json::Map<_, _> = themes
                .iter()
                .map(|(name, theme)| {
                    let color = theme.tokens.color_map()[theme.tokens.style(&scopes).foreground].to_uppercase();
                    let selector = crate::workbench::inspect_tokens::find_matching_theme_rule(theme.tokens.rules(), &scopes.names()).map_or("default".to_string(), |(selector, _)| selector);
                    (name.clone(), serde_json::Value::String(format!("{selector}: {color}")))
                })
                .collect();
            serde_json::json!({ "c": text, "t": names, "r": explanations })
        })
        .collect())
}

#[cfg(test)]
mod tests;
