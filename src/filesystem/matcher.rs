//! Name matching for quick search (prefix, Hangul initial consonants) and
//! pattern selection (`*.txt;*.rs`).
//!
//! Inputs are compared after NFC + lowercase, the same key the list sorts
//! by ([`super::name::compare_key`]).

use unicode_normalization::UnicodeNormalization;

const S_BASE: u32 = 0xAC00;
const S_LAST: u32 = 0xD7A3;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = 21 * T_COUNT;

/// Compatibility jamo (what a Korean IME types) for the 19 initial
/// consonants, in Unicode initial-consonant order.
const CHOSEONG_COMPAT: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ',
    'ㅌ', 'ㅍ', 'ㅎ',
];

/// Final consonant index (1..=27) → (final left on this syllable, initial
/// consonant index it becomes on the next syllable). `반` + `ㅏ` → `바나`.
const FINAL_SPLIT: [(u32, u32); 28] = [
    (0, 0),  // no final (unused)
    (0, 0),  // ㄱ
    (0, 1),  // ㄲ
    (1, 9),  // ㄳ → ㄱ + ㅅ
    (0, 2),  // ㄴ
    (4, 12), // ㄵ → ㄴ + ㅈ
    (4, 18), // ㄶ → ㄴ + ㅎ
    (0, 3),  // ㄷ
    (0, 5),  // ㄹ
    (8, 0),  // ㄺ → ㄹ + ㄱ
    (8, 6),  // ㄻ → ㄹ + ㅁ
    (8, 7),  // ㄼ → ㄹ + ㅂ
    (8, 9),  // ㄽ → ㄹ + ㅅ
    (8, 16), // ㄾ → ㄹ + ㅌ
    (8, 17), // ㄿ → ㄹ + ㅍ
    (8, 18), // ㅀ → ㄹ + ㅎ
    (0, 6),  // ㅁ
    (0, 7),  // ㅂ
    (17, 9), // ㅄ → ㅂ + ㅅ
    (0, 9),  // ㅅ
    (0, 10), // ㅆ
    (0, 11), // ㅇ
    (0, 12), // ㅈ
    (0, 14), // ㅊ
    (0, 15), // ㅋ
    (0, 16), // ㅌ
    (0, 17), // ㅍ
    (0, 18), // ㅎ
];

/// Consonant clusters a Korean IME makes from two consonants typed without
/// a vowel (`ㄱ`+`ㅅ` → `ㄳ`). In a quick search they mean two initials.
const CLUSTER_JAMO: [(char, [char; 2]); 11] = [
    ('ㄳ', ['ㄱ', 'ㅅ']),
    ('ㄵ', ['ㄴ', 'ㅈ']),
    ('ㄶ', ['ㄴ', 'ㅎ']),
    ('ㄺ', ['ㄹ', 'ㄱ']),
    ('ㄻ', ['ㄹ', 'ㅁ']),
    ('ㄼ', ['ㄹ', 'ㅂ']),
    ('ㄽ', ['ㄹ', 'ㅅ']),
    ('ㄾ', ['ㄹ', 'ㅌ']),
    ('ㄿ', ['ㄹ', 'ㅍ']),
    ('ㅀ', ['ㄹ', 'ㅎ']),
    ('ㅄ', ['ㅂ', 'ㅅ']),
];

/// Medial vowels a composing syllable can still grow into (`오` → `와`).
fn vowel_grows_to(v: u32) -> &'static [u32] {
    match v {
        8 => &[9, 10, 11],   // ㅗ → ㅘ ㅙ ㅚ
        13 => &[14, 15, 16], // ㅜ → ㅝ ㅞ ㅟ
        18 => &[19],         // ㅡ → ㅢ
        _ => &[],
    }
}

/// Finals a composing syllable can still grow into (`달` → `닭`).
fn final_grows_to(t: u32) -> &'static [u32] {
    match t {
        1 => &[3],                         // ㄱ → ㄳ
        4 => &[5, 6],                      // ㄴ → ㄵ ㄶ
        8 => &[9, 10, 11, 12, 13, 14, 15], // ㄹ → ㄺ … ㅀ
        17 => &[18],                       // ㅂ → ㅄ
        _ => &[],
    }
}

/// A precomposed Hangul syllable split into (initial, medial, final).
fn syllable(c: char) -> Option<(u32, u32, u32)> {
    let code = c as u32;
    if !(S_BASE..=S_LAST).contains(&code) {
        return None;
    }
    let s = code - S_BASE;
    Some((s / N_COUNT, (s % N_COUNT) / T_COUNT, s % T_COUNT))
}

/// Initial consonant index of a lone consonant: compatibility jamo
/// (`ㄱ`, IME input) or conjoining initial jamo (`U+1100..=U+1112`).
fn choseong_of_jamo(c: char) -> Option<u32> {
    if let Some(i) = CHOSEONG_COMPAT.iter().position(|&j| j == c) {
        return Some(i as u32);
    }
    let code = c as u32;
    (0x1100..=0x1112).contains(&code).then(|| code - 0x1100)
}

/// Normalized query text: NFC + lowercase, like `compare_key`.
pub fn normalize_query(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

/// Quick search: does `name_key` (a `compare_key`) start with `query`
/// (from [`normalize_query`])?
///
/// - A lone consonant matches any syllable with that initial (`ㅂ` → `바`).
/// - Other characters match exactly; mixing works (`바ㄴ` → `바나나`).
/// - `composing`: the last query character is still being composed by the
///   IME, so it may still grow: `바` also matches `반`, and `반` also
///   matches `바나` (its final may move to the next syllable), and `오`
///   also matches `와`, `달` also `닭`.
/// - A consonant cluster the IME made (`ㄳ`) also means two initials
///   (`ㄱㅅ` → `강수`).
pub fn quick_match(name_key: &str, query: &str, composing: bool) -> bool {
    let name: Vec<char> = name_key.chars().collect();
    let query: Vec<char> = query.chars().collect();
    if match_chars(&name, &query, composing) {
        return true;
    }
    let mut split = Vec::with_capacity(query.len() + 1);
    for &q in &query {
        match CLUSTER_JAMO.iter().find(|(c, _)| *c == q) {
            Some((_, pair)) => split.extend_from_slice(pair),
            None => split.push(q),
        }
    }
    split.len() != query.len() && match_chars(&name, &split, composing)
}

fn match_chars(name: &[char], query: &[char], composing: bool) -> bool {
    if query.len() > name.len() + usize::from(composing) {
        return false;
    }
    for (i, &q) in query.iter().enumerate() {
        let last = i + 1 == query.len();
        let Some(&n) = name.get(i) else {
            return false;
        };
        if q == n {
            continue;
        }
        if let Some(cho) = choseong_of_jamo(q) {
            if syllable(n).is_some_and(|(c, _, _)| c == cho) {
                continue;
            }
            return false;
        }
        if !(last && composing) {
            return false;
        }
        return composing_matches(q, n, name.get(i + 1).copied());
    }
    true
}

/// The last, still-composing query syllable `q` against name syllable `n`
/// (and the one after it, `next`).
fn composing_matches(q: char, n: char, next: Option<char>) -> bool {
    let (Some((qc, qv, qt)), Some((nc, nv, nt))) = (syllable(q), syllable(n)) else {
        return false;
    };
    if qc != nc {
        return false;
    }
    // `바` may become `반`; `오` may become `와`/`왁`.
    if qt == 0 {
        return qv == nv || vowel_grows_to(qv).contains(&nv);
    }
    if qv != nv {
        return false;
    }
    // `달` may become `닭`.
    if final_grows_to(qt).contains(&nt) {
        return true;
    }
    // `반` may become `바` + `ㄴ…` once a vowel follows.
    let (keep, moves_to) = FINAL_SPLIT[qt as usize];
    nt == keep
        && next
            .and_then(syllable)
            .is_some_and(|(c, _, _)| c == moves_to)
}

/// Pattern selection (`Num+`/`Num-`): `;`-separated wildcards, `*` any run,
/// `?` one character. `*.*` means everything, as in Total Commander and
/// Windows. A pattern ending in `/` or `\` applies to folders, others to
/// files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternSet {
    patterns: Vec<(Vec<char>, bool)>,
}

impl PatternSet {
    pub fn parse(text: &str) -> Self {
        let patterns = text
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| {
                let for_dirs = p.ends_with('/') || p.ends_with('\\');
                let p = p.trim_end_matches(['/', '\\']);
                let p = if p == "*.*" { "*" } else { p };
                (normalize_query(p).chars().collect(), for_dirs)
            })
            .filter(|(p, _): &(Vec<char>, bool)| !p.is_empty())
            .collect();
        Self { patterns }
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// `name_key` is a `compare_key` of the full name.
    pub fn matches(&self, name_key: &str, is_dir: bool) -> bool {
        let name: Vec<char> = name_key.chars().collect();
        self.patterns
            .iter()
            .any(|(p, for_dirs)| *for_dirs == is_dir && glob(p, &name))
    }
}

/// Iterative wildcard match with single backtrack point: O(n·m) worst case,
/// no recursion.
fn glob(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    p = sp + 1;
                    n = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qm(name: &str, query: &str) -> bool {
        quick_match(&normalize_query(name), &normalize_query(query), false)
    }

    fn qm_composing(name: &str, query: &str) -> bool {
        quick_match(&normalize_query(name), &normalize_query(query), true)
    }

    #[test]
    fn ascii_prefix_case_insensitive() {
        assert!(qm("Banana.txt", "ba"));
        assert!(qm("banana.txt", "BAN"));
        assert!(!qm("banana.txt", "an"), "prefix only");
        assert!(qm("x", ""), "empty query matches");
        assert!(!qm("ba", "bad"), "longer than name");
    }

    #[test]
    fn choseong_matches_syllables() {
        assert!(qm("바나나.txt", "ㅂㄴㄴ"));
        assert!(qm("바나나.txt", "ㅂ"));
        assert!(!qm("바나나.txt", "ㄴ"));
        // Double consonants are their own initials.
        assert!(qm("빵", "ㅃ"));
        assert!(!qm("방", "ㅃ"));
    }

    #[test]
    fn mixed_syllable_and_choseong() {
        assert!(qm("바나나", "바ㄴ"));
        assert!(!qm("바나나", "반"), "not composing: exact syllable");
        assert!(!qm("버나나", "바ㄴ"));
    }

    #[test]
    fn lone_consonant_in_name_matches_itself() {
        assert!(qm("ㄱ폴더", "ㄱ"));
        assert!(qm("ㄱ폴더", "ㄱㅍ"));
    }

    #[test]
    fn nfd_name_matches_nfc_query() {
        let nfd = "\u{1107}\u{1161}\u{1102}\u{1161}"; // 바나 decomposed
        assert!(qm(nfd, "바나"));
        assert!(qm(nfd, "ㅂㄴ"));
    }

    #[test]
    fn conjoining_initial_jamo_query() {
        assert!(qm("바나나", "\u{1107}"));
    }

    #[test]
    fn composing_open_syllable_may_gain_final() {
        assert!(qm_composing("반찬", "바"));
        assert!(qm_composing("바나나", "바"));
        assert!(!qm_composing("버스", "바"));
    }

    #[test]
    fn composing_final_may_move_to_next_syllable() {
        // Typing 바나나: 바 → 반 → 바나 ...
        assert!(qm_composing("바나나", "반"));
        assert!(qm_composing("반찬", "반"), "or stay as typed");
        assert!(!qm_composing("바다", "반"));
        assert!(!qm_composing("바", "반"), "no next syllable");
    }

    #[test]
    fn composing_double_final_splits() {
        // 닭 = 달 + ㄱ: 달걀
        assert!(qm_composing("달걀", "닭"));
        // 값 = 갑 + ㅅ: 갑시다
        assert!(qm_composing("갑시다", "값"));
        assert!(!qm_composing("갑자기", "값"));
    }

    #[test]
    fn composing_vowel_may_grow() {
        // Typing 와이파이: ㅇ → 오 → 와
        assert!(qm_composing("와이파이", "오"));
        assert!(qm_composing("왁스", "오"));
        assert!(qm_composing("위키", "우"));
        assert!(qm_composing("의자", "으"));
        assert!(!qm_composing("와이파이", "아"));
        assert!(!qm("와이파이", "오"), "not composing: exact");
        // A syllable with a final keeps its vowel (a vowel moves the final).
        assert!(!qm_composing("왁스", "옥"));
    }

    #[test]
    fn composing_final_may_grow() {
        assert!(qm_composing("닭갈비", "달"));
        assert!(qm_composing("값", "갑"));
        assert!(qm_composing("앉다", "안"));
        assert!(!qm_composing("닭갈비", "단"));
        assert!(!qm("닭갈비", "달"));
    }

    #[test]
    fn consonant_cluster_means_two_initials() {
        assert!(qm("강수.txt", "ㄳ"));
        assert!(qm("버스", "ㅄ"));
        assert!(qm("라그", "ㄺ"));
        assert!(!qm("가나다", "ㄳ"));
        assert!(qm_composing("강수", "ㄳ"));
        // A literal cluster in the name still matches itself.
        assert!(qm("ㄳ폴더", "ㄳ"));
        assert!(qm("강수", "강ㅅ"));
        assert!(!qm("강수", "가ㅅ"));
    }

    #[test]
    fn composing_only_affects_last_char() {
        assert!(!qm_composing("바나나", "반ㄴ"));
        assert!(qm_composing("바나나", "바나"));
    }

    #[test]
    fn composing_non_hangul_is_exact() {
        assert!(!qm_composing("abc", "x"));
        assert!(qm_composing("abc", "a"));
    }

    #[test]
    fn pattern_basic_wildcards() {
        let p = PatternSet::parse("*.txt");
        assert!(p.matches("a.txt", false));
        assert!(!p.matches("a.txt.bak", false));
        assert!(!p.matches("a.txt", true), "files only");
        let q = PatternSet::parse("file?.rs");
        assert!(q.matches("file1.rs", false));
        assert!(!q.matches("file10.rs", false));
    }

    #[test]
    fn pattern_star_dot_star_is_everything() {
        let p = PatternSet::parse("*.*");
        assert!(p.matches("makefile", false));
        assert!(p.matches("a.b", false));
    }

    #[test]
    fn pattern_list_and_case() {
        let p = PatternSet::parse(" *.RS ; *.toml ;; ");
        assert!(p.matches(&normalize_query("Main.rs"), false));
        assert!(p.matches("cargo.toml", false));
        assert!(!p.matches("readme.md", false));
    }

    #[test]
    fn pattern_for_folders() {
        let p = PatternSet::parse("src*/;*.md");
        assert!(p.matches("src", true));
        assert!(p.matches("src-old", true));
        assert!(!p.matches("src", false));
        assert!(p.matches("a.md", false));
        assert!(!p.matches("docs.md", true));
        assert!(PatternSet::parse("*\\").matches("any", true));
    }

    #[test]
    fn pattern_empty_and_hangul() {
        assert!(PatternSet::parse(" ; ").is_empty());
        assert!(PatternSet::parse("바*").matches("바나나.txt", false));
    }

    #[test]
    fn glob_backtracking() {
        let p = PatternSet::parse("*a*b*c");
        assert!(p.matches("xxaxxbxxc", false));
        assert!(!p.matches("xxaxxcxxb", false));
        assert!(PatternSet::parse("*").matches("", false));
    }
}
