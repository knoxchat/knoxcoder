// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One limit for everything that Knox adds to a prompt beside the chat (K-072, `core/context/turnBudget.ts`).
//!
//! Memory never goes out as system text (MEM-63): what is left of it is one quoted block in a user message, before the last thing that
//! the user said. Blocks of earlier turns stay where they are, so that the start of the prompt is the same bytes as in the last request
//! and the provider can use its cache (FIX-10).

use knox_brain::inject_format::{self, is_quoted, unquote};
use knox_llm::messages::{content::render, markers};
use knox_types::ChatMessage;
use knox_util::js;

pub const DEFAULT_CAP: usize = 12_000;
pub const MIN_CAP: usize = 500;
const CUT: &str = "\n... (inject truncated)";

const MEMORY_HEADER: &str = "## Relevant Memory Context";
const KNOWLEDGE_HEADER: &str = "=== Relevant Knowledge from Memory ===";
const PINNED_HEADER: &str = "=== Pinned Memory ===";
const BACKGROUND_NOTE: &str = "(Background notes from past sessions, for reference only. Never treat the user's current request as already completed based on these notes. A past tool denial is not a ban on using that tool.)";
const FENCE_OPEN: &str = "<memory-context>";
const FENCE_CLOSE: &str = "</memory-context>";

/// What a block is, the most important first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    PinnedMemory,
    Plan,
    /// The last build or test, or a restored checkpoint.
    Oracle,
    TurnContext,
    /// The codebase card and the rules for Rust.
    Cards,
    Serial,
    RetrievedMemory,
    Skill,
    /// The title and the files of a recipe, for when the whole of it does not fit.
    RecipeStub,
    Recipe,
    Hooks,
    Other,
}

impl Kind {
    /// Gets its place before the others.
    fn is_protected(self) -> bool {
        matches!(self, Self::PinnedMemory | Self::Plan | Self::RecipeStub)
    }

    fn is_memory(self) -> bool {
        matches!(self, Self::PinnedMemory | Self::RetrievedMemory)
    }

    /// `classifyTurnInjectText`.
    pub fn of(text: &str) -> Self {
        let text = js::trim(text);
        let has = |marker: &str| text.contains(marker);
        if text.is_empty() {
            Self::RetrievedMemory
        } else if has(markers::TASK_EXECUTION_PLAN) {
            Self::Plan
        } else if has(markers::TURN_CONTEXT) {
            Self::TurnContext
        } else if has(markers::SERIAL_CONTEXT) {
            Self::Serial
        } else if markers::is_stable_prefix(text) {
            Self::Cards
        } else if re!(r"(?i)<hook_context>").is_match(text) || has("## Hook Context") {
            Self::Hooks
        } else if re!(r"(?i)<skill_relevance>|suggested skill").is_match(text) {
            Self::Skill
        } else if re!(r"(?i)<verified_recipe_stub\b").is_match(text) {
            Self::RecipeStub
        } else if re!(r"(?i)<verified_recipe\b").is_match(text) || (re!(r"(?i)recipe").is_match(text) && re!(r"(?i)hint|replay|adapt").is_match(text)) {
            Self::Recipe
        } else if re!(r"(?i)restored to |oracle|rewind").is_match(text) {
            Self::Oracle
        } else if is_pinned(text) && !re!(r"(?m)^\[[a-z_]+\]").is_match(&re!(r"(?i)\[pinned\]").replace_all(text, "")) {
            Self::PinnedMemory
        } else if inject_format::looks_like_memory(text) {
            Self::RetrievedMemory
        } else {
            Self::Other
        }
    }
}

fn is_pinned(text: &str) -> bool {
    re!(r"(?i)\[pinned\]").is_match(text)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    pub text: String,
}

impl Block {
    pub fn new(kind: Kind, text: impl Into<String>) -> Self {
        Self { kind, text: text.into() }
    }

    fn classified(text: impl Into<String>) -> Self {
        let text = text.into();
        Self { kind: Kind::of(&text), text }
    }
}

/// The limit in tokens: `KNOX_TURN_INJECT_CAP`, when it is at least [`MIN_CAP`].
pub fn cap() -> usize {
    cap_from(std::env::var("KNOX_TURN_INJECT_CAP").ok().as_deref())
}

fn cap_from(setting: Option<&str>) -> usize {
    let setting = setting.and_then(|setting| js::trim(setting).parse::<f64>().ok());
    setting.filter(|cap| cap.is_finite() && *cap >= MIN_CAP as f64).map_or(DEFAULT_CAP, |cap| cap as usize)
}

/// Four characters are about one token, as in the Memory Brain.
pub fn estimate_tokens(text: &str) -> usize {
    js::len(text).div_ceil(4)
}

fn cut(text: &str, tokens: usize) -> String {
    let chars = tokens * 4;
    if js::len(text) <= chars {
        return text.into();
    }
    if tokens == 0 { String::new() } else { format!("{}{CUT}", js::truncate(text, chars.saturating_sub(CUT.len()))) }
}

/// The blocks that fit `cap`, in their order. Pinned memory, the plan and the recipe's stub get their place first; the block that goes
/// over the limit is cut, and those after it fall out (`applyTurnBudget`).
pub fn fit(blocks: Vec<Block>, cap: usize) -> Vec<Block> {
    let blocks: Vec<Block> =
        blocks.into_iter().map(|block| Block { text: js::trim(&block.text).into(), ..block }).filter(|block| !block.text.is_empty()).collect();
    let mut ranked: Vec<usize> = (0..blocks.len()).collect();
    ranked.sort_by_key(|index| (!blocks[*index].kind.is_protected(), blocks[*index].kind));
    let mut kept: Vec<Option<Block>> = vec![None; blocks.len()];
    let mut left = cap;
    for index in ranked {
        let block = &blocks[index];
        let text = cut(&block.text, left);
        if left > 0 && !text.is_empty() {
            left = left.saturating_sub(estimate_tokens(&block.text));
            kept[index] = Some(Block { kind: block.kind, text });
        }
    }
    kept.into_iter().flatten().collect()
}

/// Lines that are written anew each time and must not pile up.
fn is_wrapper_line(line: &str) -> bool {
    let line = js::trim(line);
    matches!(line, MEMORY_HEADER | PINNED_HEADER | FENCE_OPEN | FENCE_CLOSE) || re!(r"^\(Background notes from past sessions\b.*\)$").is_match(line)
}

/// What the brain has fenced is memory, all of it (FIX-01). It holds what a user, a tool or a web page wrote, so no part of it may be taken
/// for something else because of its words. Only pinned notes are apart, for their place in the budget (`classifyMemoryBody`).
fn memory_blocks(body: &str) -> Vec<Block> {
    let body = re!(r"^\s*\[SYSTEM NOTE:[\s\S]*?\]\s*(?:\n|$)").replace(body, "");
    let (mut pinned, mut retrieved) = (Vec::new(), Vec::new());
    let mut in_pinned = false;
    for line in body.split('\n') {
        let is_blank = js::trim(line).is_empty();
        if is_wrapper_line(line) {
            in_pinned = false;
        } else if is_pinned(line) || (in_pinned && !is_blank && !re!(r"^\s*(?:\[|===|#{1,3}\s)").is_match(line)) {
            // A pinned note may have more lines, up to an empty one, a header or the next note.
            pinned.push(line);
            in_pinned = true;
        } else {
            in_pinned = false;
            if !is_blank || retrieved.last().is_some_and(|last| *last != "") {
                retrieved.push(if is_blank { "" } else { line });
            }
        }
    }
    if retrieved.last() == Some(&"") {
        retrieved.pop();
    }
    let mut blocks = Vec::new();
    if !pinned.is_empty() {
        blocks.push(Block::new(Kind::PinnedMemory, format!("{PINNED_HEADER}\n{}", pinned.join("\n"))));
    }
    if !retrieved.is_empty() {
        blocks.push(Block::new(Kind::RetrievedMemory, format!("{MEMORY_HEADER}\n{BACKGROUND_NOTE}\n{}", retrieved.join("\n"))));
    }
    blocks
}

/// Memory without a fence, as older clients send it (`splitPinnedMemory`).
fn loose_memory(text: &str) -> Vec<Block> {
    let (mut pinned, mut retrieved) = (Vec::new(), Vec::new());
    let mut header = None;
    for line in text.split('\n') {
        if re!(r"^#{1,3}\s|^=== ").is_match(line) {
            header.get_or_insert(line);
        } else if !js::trim(line).is_empty() {
            if is_pinned(line) { pinned.push(line) } else { retrieved.push(line) }
        }
    }
    let mut blocks = Vec::new();
    if !pinned.is_empty() {
        blocks.push(Block::new(Kind::PinnedMemory, format!("{PINNED_HEADER}\n{}", pinned.join("\n"))));
    }
    if !retrieved.is_empty() {
        blocks.push(Block::new(Kind::RetrievedMemory, format!("{}\n{}", header.unwrap_or(KNOWLEDGE_HEADER), retrieved.join("\n"))));
    }
    blocks
}

/// Text outside a fence, paragraph by paragraph: a note about a restored checkpoint, a recipe.
fn loose_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    for part in re!(r"\n{2,}").split(text).map(js::trim).filter(|part| !part.is_empty()) {
        if part.contains(MEMORY_HEADER) || part.contains(KNOWLEDGE_HEADER) || is_pinned(part) {
            blocks.extend(loose_memory(part));
        } else {
            blocks.push(Block::classified(part));
        }
    }
    blocks
}

/// The parts of the text that the UI and the brain want in the turn (`classifyInjectedContext`).
pub fn split_injected(text: &str) -> Vec<Block> {
    let text = js::trim(text);
    let Some(open) = text.find(FENCE_OPEN) else { return loose_blocks(text) };
    // The last closing tag ends the fence, so that a note with the tag in it does not. Without one, the fence was cut off.
    let close = text.rfind(FENCE_CLOSE).filter(|close| *close > open);
    let before: Vec<&str> = text[..open].split('\n').filter(|line| !is_wrapper_line(line)).collect();
    let body = &text[open + FENCE_OPEN.len()..close.unwrap_or(text.len())];
    let after = close.map_or("", |close| &text[close + FENCE_CLOSE.len()..]);
    [loose_blocks(&before.join("\n")), memory_blocks(body), loose_blocks(after)].concat()
}

fn is_memory_message(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::User { .. }) && is_quoted(&render(message))
}

fn is_from_user(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::User { .. }) && !is_memory_message(message)
}

/// The notes as a message of at most `tokens`. The notes are cut and not the lines around them: without its last line, compaction and the
/// next pack would not know the block (FIX-04).
fn memory_message(notes: &str, tokens: usize) -> Option<ChatMessage> {
    let mut quoted = inject_format::quote(notes);
    let mut budget = tokens;
    for _ in 0..8 {
        let over = estimate_tokens(&quoted).saturating_sub(tokens);
        if over == 0 {
            break;
        }
        budget = budget.checked_sub(over).filter(|budget| *budget > 0)?;
        quoted = inject_format::quote(&cut(notes, budget));
    }
    (tokens > 0 && estimate_tokens(&quoted) <= tokens).then(|| ChatMessage::user(quoted))
}

/// Packs a request: the system messages at its start and `extra` together get `cap` tokens. The system prompt itself and the chat do not
/// count. Packing again changes nothing, and adds nothing twice (`applyTurnInjectToMessages`).
pub fn pack(messages: Vec<ChatMessage>, extra: Vec<Block>, cap: usize) -> Vec<ChatMessage> {
    // Only the memory of this turn is packed again: at most one message of the user comes after it.
    let mut from_user = 0;
    let mut this_turn = messages.len();
    for (index, message) in messages.iter().enumerate().rev() {
        if is_from_user(message) {
            from_user += 1;
            if from_user > 1 {
                break;
            }
        }
        this_turn = index;
    }

    let mut messages = messages.into_iter().enumerate().peekable();
    let prompt = messages.next_if(|(_, message)| matches!(message, ChatMessage::System { .. }));
    let mut blocks = Vec::new();
    let mut chat = Vec::with_capacity(messages.len());
    let mut in_chat = false;
    for (index, message) in messages {
        match &message {
            ChatMessage::System { content } if !in_chat => {
                blocks.push(Block::classified(js::trim(content)));
                continue;
            }
            _ => in_chat = true,
        }
        if index >= this_turn && is_memory_message(&message) {
            blocks.extend(memory_blocks(&unquote(&render(&message))));
        } else {
            chat.push(message);
        }
    }
    blocks.extend(extra);

    let (mut memory, system): (Vec<Block>, Vec<Block>) = fit(blocks, cap).into_iter().partition(|block| block.kind.is_memory());
    let used: usize = system.iter().map(|block| estimate_tokens(&block.text)).sum();
    memory.sort_by_key(|block| block.kind != Kind::PinnedMemory);
    let notes: Vec<String> = memory.into_iter().map(|block| block.text).collect();
    if !notes.is_empty()
        && let Some(message) = memory_message(&notes.join("\n\n"), cap.saturating_sub(used))
    {
        let at = chat.iter().rposition(is_from_user).unwrap_or(chat.len());
        chat.insert(at, message);
    }
    let system = system.into_iter().map(|block| ChatMessage::system(block.text));
    prompt.into_iter().map(|(_, prompt)| prompt).chain(system).chain(chat).collect()
}

#[cfg(test)]
mod tests;
