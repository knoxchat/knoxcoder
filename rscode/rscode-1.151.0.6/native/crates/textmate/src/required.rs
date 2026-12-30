//! The ASCII bytes a line must hold before a pattern can match it, read from the pattern's source, so the scanner can
//! skip a search without running Oniguruma. A wrong set loses tokens: what this reader does not know gives no set at all.

/// A set of ASCII bytes, a bit for each.
pub type ByteSet = u128;

/// The most characters a class can hold and still give a set: nearly every line has one of a wider class.
const MAX_CLASS_SIZE: u32 = 8;

const POSIX_CLASSES: [&[u8]; 14] = [b"alnum", b"alpha", b"ascii", b"blank", b"cntrl", b"digit", b"graph", b"lower", b"print", b"punct", b"space", b"upper", b"word", b"xdigit"];

/// The ASCII bytes of `text`.
pub fn ascii_bytes(text: &str) -> ByteSet {
    text.bytes().fold(0, |set, byte| set | bit(byte))
}

/// Every match of `source`, in the syntax of Oniguruma's doc/RE, needs one byte of each set somewhere on the line, also
/// before the match for a lookbehind. No sets: the pattern can match any line, or the reader does not know it.
pub fn required_sets(source: &str) -> Vec<ByteSet> {
    let mut sets = read(source.as_bytes()).unwrap_or_default();
    // Punctuation sorts before letters, and fewer lines have it.
    sets.sort_unstable();
    sets.dedup();
    sets
}

/// A group that is still open.
struct Group {
    /// The sets of each branch read so far.
    branches: Vec<Vec<ByteSet>>,
    /// False in a negative lookaround.
    is_needed: bool,
}

fn read(mut rest: &[u8]) -> Option<Vec<ByteSet>> {
    let mut open = vec![Group { branches: vec![Vec::new()], is_needed: true }];
    while let Some(&byte) = rest.split_off_first() {
        let sets = match byte {
            b'(' => {
                open.push(Group { branches: vec![Vec::new()], is_needed: group_is_needed(&mut rest) });
                continue;
            }
            b'|' => {
                open.last_mut()?.branches.push(Vec::new());
                continue;
            }
            b')' => {
                let group = open.pop()?;
                if group.is_needed { sets_of_all(group.branches) } else { Vec::new() }
            }
            b'[' => vec![class(&mut rest)?],
            b'\\' => vec![escaped(&mut rest)?.map_or(0, bit)],
            b'.' | b'^' | b'$' => Vec::new(),
            b'*' | b'+' | b'?' => return None,
            _ => vec![bit(byte)],
        };
        if is_repeated_from_one(&mut rest) {
            open.last_mut()?.branches.last_mut()?.extend(sets.into_iter().filter(|&set| set != 0));
        }
    }
    let pattern = open.pop()?;
    open.is_empty().then(|| sets_of_all(pattern.branches))
}

/// 0 for a byte of a character past ASCII.
fn bit(byte: u8) -> ByteSet {
    if byte.is_ascii() { 1 << byte } else { 0 }
}

/// What a match of any one of the branches needs: the union of the narrowest set of each.
fn sets_of_all(mut branches: Vec<Vec<ByteSet>>) -> Vec<ByteSet> {
    if branches.len() == 1 {
        return branches.remove(0);
    }
    let union = branches.iter().try_fold(0, |union, sets| Some(union | sets.iter().min_by_key(|set| set.count_ones())?));
    union.into_iter().collect()
}

/// Reads the opening of a group after its `(`: whether a match needs what the group holds. The `?` or `*` of an opening
/// it does not know stays, and `read` refuses it as a quantifier of nothing.
fn group_is_needed(rest: &mut &[u8]) -> bool {
    for (opening, is_needed) in [("?:", true), ("?>", true), ("?=", true), ("?<=", true), ("?!", false), ("?<!", false)] {
        if let Some(inside) = rest.strip_prefix(opening.as_bytes()) {
            *rest = inside;
            return is_needed;
        }
    }
    if rest.starts_with(b"?<")
        && let Some(end) = rest.iter().position(|&byte| byte == b'>')
    {
        *rest = &rest[end + 1..];
    }
    true
}

/// Reads an escape after its `\`: the character it stands for, `Some(None)` when that is no single ASCII character.
fn escaped(rest: &mut &[u8]) -> Option<Option<u8>> {
    match *rest.split_off_first()? {
        b'w' | b'W' | b's' | b'S' | b'd' | b'D' | b'h' | b'H' | b'R' | b'b' | b'B' | b'A' | b'Z' | b'z' | b'G' | b'n' | b't' | b'r' | b'f' | b'v' | b'a' | b'e' => Some(None),
        // A back reference or an octal character.
        b'0'..=b'9' => {
            while rest.first().is_some_and(u8::is_ascii_digit) {
                rest.split_off_first();
            }
            Some(None)
        }
        byte if byte.is_ascii_alphabetic() => None,
        byte => Some(byte.is_ascii().then_some(byte)),
    }
}

/// Reads a class after its `[`: its characters, 0 when it is negated, wide or holds more than single ASCII characters.
fn class(rest: &mut &[u8]) -> Option<ByteSet> {
    let is_negated = rest.first() == Some(&b'^');
    if is_negated {
        rest.split_off_first();
    }
    let mut set = 0;
    let mut has_other = false;
    // A `]` in the first place is a member.
    let mut is_first = true;
    while is_first || rest.first() != Some(&b']') {
        is_first = false;
        let start = class_member(rest)?;
        let mut end = start;
        if rest.starts_with(b"-") && !rest.starts_with(b"-]") {
            rest.split_off_first();
            end = class_member(rest)?;
        }
        match (start, end) {
            (Some(start), Some(end)) if start <= end => (start..=end).for_each(|byte| set |= bit(byte)),
            _ => has_other = true,
        }
    }
    rest.split_off_first();
    Some(if is_negated || has_other || set.count_ones() > MAX_CLASS_SIZE { 0 } else { set })
}

/// Reads one member of a class, as `escaped` reads an escape. None for a nested class and an intersection.
fn class_member(rest: &mut &[u8]) -> Option<Option<u8>> {
    match *rest.split_off_first()? {
        b'[' => {
            let name = rest.strip_prefix(b":")?;
            let name = name.strip_prefix(b"^").unwrap_or(name);
            let length = name.iter().position(|&byte| byte == b':')?;
            if !POSIX_CLASSES.contains(&&name[..length]) {
                return None;
            }
            *rest = name[length..].strip_prefix(b":]")?;
            Some(None)
        }
        b'&' if rest.first() == Some(&b'&') => None,
        b'\\' => escaped(rest),
        byte => Some(byte.is_ascii().then_some(byte)),
    }
}

/// Reads the quantifiers after an atom: whether a match holds the atom at least once.
fn is_repeated_from_one(rest: &mut &[u8]) -> bool {
    let mut from_one = true;
    loop {
        match rest.first() {
            Some(&quantifier @ (b'*' | b'+' | b'?')) => {
                from_one &= quantifier == b'+';
                rest.split_off_first();
                // `+?` and `++` are one quantifier, the lazy and the possessive `+`.
                if matches!(rest.first(), Some(b'?' | b'+')) {
                    rest.split_off_first();
                }
            }
            // `{2}?` is optional, `{2,3}?` is lazy: the next round reads both as optional.
            Some(b'{') => {
                let Some((minimum, length)) = interval(rest) else { return from_one };
                from_one &= minimum > 0;
                *rest = &rest[length..];
            }
            _ => return from_one,
        }
    }
}

/// The minimum and the length of the `{n}`, `{n,}`, `{,m}` or `{n,m}` that `rest` starts with; any other `{` is a literal.
fn interval(rest: &[u8]) -> Option<(u32, usize)> {
    let length = rest.iter().position(|&byte| byte == b'}')? + 1;
    let bounds = std::str::from_utf8(&rest[1..length - 1]).ok()?;
    let (low, high) = bounds.split_once(',').unwrap_or((bounds, bounds));
    if (low.is_empty() && high.is_empty()) || !(low.bytes().chain(high.bytes())).all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // `{3,1}` is `{1,3}`, possessive.
    Some((low.parse().unwrap_or(0).min(high.parse().unwrap_or(u32::MAX)), length))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The characters of each set, for a pattern Oniguruma compiles.
    fn sets(source: &str) -> Vec<String> {
        onig::Regex::new(source).unwrap_or_else(|error| panic!("{source}: {error}"));
        required_sets(source).into_iter().map(|set| (0..128u8).filter(|&byte| set & bit(byte) != 0).map(char::from).collect()).collect()
    }

    const NONE: [&str; 0] = [];

    #[test]
    fn a_literal_gives_its_character() {
        assert_eq!(sets("if"), ["f", "i"]);
        assert_eq!(sets(r"\.\(\\\/"), ["(", ".", "/", "\\"]);
        assert_eq!(sets("a }]\n"), ["\n", " ", "]", "a", "}"]);
        assert_eq!(sets("éa"), ["a"]);
    }

    #[test]
    fn a_class_gives_its_characters_up_to_eight() {
        assert_eq!(sets("[abc]"), ["abc"]);
        assert_eq!(sets("[a-h]"), ["abcdefgh"]);
        assert_eq!(sets("[a-i]"), NONE);
        assert_eq!(sets("[-a]"), ["-a"]);
        assert_eq!(sets("[a-c-]"), ["-abc"]);
        assert_eq!(sets("[!--]x"), ["x"]);
        assert_eq!(sets(r"[]\-\\\]]"), ["-\\]"]);
        assert_eq!(sets("[a&b]"), ["&ab"]);
        for (source, why) in [("[^a]x", "negated"), ("[^]a]x", "negated"), ("[aé]x", "not ASCII"), ("[a-é]x", "not ASCII"), (r"[a\s]x", "an escape"), (r"[\1a]x", "octal")] {
            assert_eq!(sets(source), ["x"], "{why}");
        }
    }

    #[test]
    fn a_posix_class_gives_nothing() {
        assert_eq!(sets("[[:upper:]]"), NONE);
        assert_eq!(sets("[_$[:alnum:]]x"), ["x"]);
        assert_eq!(sets("[[:^space:]]x"), ["x"]);
    }

    #[test]
    fn a_group_and_a_positive_lookaround_give_what_they_hold() {
        assert_eq!(sets("(a)(?:b)(?>c)(?<name>d)"), ["a", "b", "c", "d"]);
        assert_eq!(sets("(?<=a)b(?=c)"), ["a", "b", "c"]);
        assert_eq!(sets("(?<!a)b(?!c)"), ["b"]);
    }

    #[test]
    fn a_repeat_gives_its_atom_from_a_minimum_of_one() {
        for source in ["xa+", "xa+?", "xa++", "xa{1}", "xa{2,}", "xa{1,3}", "x(?:ya?|a){1,3}a", "xa{3,1}"] {
            assert!(sets(source).contains(&"a".into()), "{source}");
        }
        for source in ["xa*", "xa?", "xa*?", "xa?+", "xa++?", "xa+*", "xa{0,3}", "xa{0}", "xa{,3}", "xa{2}?", "x(?:a){0,1}", "x[a]*"] {
            assert_eq!(sets(source), ["x"], "{source}");
        }
        assert_eq!(sets("a{,}"), [",", "a", "{", "}"]);
        assert_eq!(sets("a{x}*"), ["a", "x", "{"]);
    }

    #[test]
    fn an_alternation_gives_the_union_of_a_set_of_each_branch() {
        assert_eq!(sets("a|b"), ["ab"]);
        assert_eq!(sets("([ab]c|d)e"), ["cd", "e"]);
        assert_eq!(sets("(a|)b"), ["b"]);
        assert_eq!(sets("(|a)b"), ["b"]);
        assert_eq!(sets("(a||c)b"), ["b"]);
        assert_eq!(sets(r"(a|\w)b"), ["b"]);
        assert_eq!(sets("a|b?"), NONE);
    }

    #[test]
    fn an_escape_that_is_no_literal_gives_nothing() {
        assert_eq!(sets(r"\w\W\s\S\d\D\h\H\R\b\B\n\t\r\f\v\a\ex"), ["x"]);
        assert_eq!(sets(r"\Ax\Z\z"), ["x"]);
        assert_eq!(sets(r"\Gx.^$"), ["x"]);
        assert_eq!(sets(r"(x)\1"), ["x"]);
        assert_eq!(sets(r"\101x"), ["x"]);
    }

    #[test]
    fn a_source_the_reader_does_not_know_gives_no_sets() {
        let sources = [
            r"\x41x", r"\x{41}x", r"\u0041x", r"\o{101}x", r"\cAx", r"\C-ax", r"\p{Lu}x", r"\P{Lu}x", r"\Xx", r"x\Ky", r"x\Qy", r"[\x41]x", r"[\p{Lu}]x",
            "(?i)x", "x(?i)y", "(?i:x)", "(?x) x # y", "(?m:.)x", "(?-i:x)", "x(?#y)", "(?W)x",
            "(x)?(?(1)y|z)", "x(?~y)", "x(?~|y)", "x(*FAIL)", "x(?{y})", r"(?<n>x)\k<n>", r"(?<n>x)\g<n>", "(?'n'x)",
            "[a&&b]x", "[a[b]]x", "[[:upper:][a]]x", "[[:a]]x",
        ];
        for source in sources {
            assert_eq!(sets(source), NONE, "{source}");
        }
    }
}
