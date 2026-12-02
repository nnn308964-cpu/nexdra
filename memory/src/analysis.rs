//! Text analysis for Arabic and English (and mixed text). Offline and deterministic: normalization, tokenization,
//! light stemming and stop-word removal. This is rule based, not a trained morphological analyser; Arabic stemming
//! removes only the most common clitics and endings, and English stemming handles regular inflection.

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub term: String,
    pub pos: u32,
}

pub fn is_arabic_char(c: char) -> bool {
    matches!(c, '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{FB50}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}')
}

/// Arabic orthographic normalization: strip diacritics and tatweel, unify alef/yaa/taa-marbuta/hamza carriers,
/// map Arabic-Indic digits to ASCII, lowercase Latin text.
pub fn normalize(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{0640}' | '\u{06D6}'..='\u{06ED}' => {}
            'أ' | 'إ' | 'آ' | 'ٱ' => o.push('ا'),
            'ى' | 'ئ' | 'ی' => o.push('ي'),
            'ة' => o.push('ه'),
            'ؤ' => o.push('و'),
            'ک' => o.push('ك'),
            '٠'..='٩' => o.push(char::from(b'0' + (c as u32 - '٠' as u32) as u8)),
            '۰'..='۹' => o.push(char::from(b'0' + (c as u32 - '۰' as u32) as u8)),
            c => o.extend(c.to_lowercase()),
        }
    }
    o
}

const EN_STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "for", "with", "at", "by", "from", "is", "are", "was", "were", "be", "been", "it", "this", "that", "these", "those", "as", "i", "you", "we",
    "they", "he", "she", "my", "your", "our", "their", "do", "does", "did", "not", "no", "if", "then", "so", "but", "about", "what", "which", "who", "how", "when", "where", "can", "will", "would",
    "should", "could", "has", "have", "had", "me", "us",
];
const AR_STOP: &[&str] = &[
    "ال",
    "في",
    "من",
    "علي",
    "الي",
    "عن",
    "هذا",
    "هذه",
    "ذلك",
    "تلك",
    "ان",
    "ما",
    "هو",
    "هي",
    "هم",
    "انا",
    "نحن",
    "انت",
    "كان",
    "كانت",
    "ثم",
    "او",
    "مع",
    "كل",
    "بعد",
    "قبل",
    "التي",
    "الذي",
    "الذين",
    "لا",
    "لم",
    "لن",
    "قد",
    "هل",
    "كيف",
    "ماذا",
    "متي",
    "اين",
    "و",
    "ب",
    "ل",
    "ك",
    "ف",
];

pub fn is_stopword(t: &str) -> bool {
    EN_STOP.contains(&t) || AR_STOP.contains(&t)
}

fn strip_suffix_chars<'a>(w: &'a str, suf: &str, min_left: usize) -> Option<&'a str> {
    let rest = w.strip_suffix(suf)?;
    (rest.chars().count() >= min_left).then_some(rest)
}

fn stem_ar(w: &str) -> String {
    let mut w = w.to_string();
    for p in ["وال", "بال", "كال", "فال", "لل", "ال"] {
        if let Some(r) = w.strip_prefix(p) {
            if r.chars().count() >= 3 {
                w = r.to_string();
                break;
            }
        }
    }
    for s in ["ات", "ون", "ين", "ان", "ها", "هم", "كم", "نا", "ه", "ي"] {
        if let Some(r) = strip_suffix_chars(&w, s, 3) {
            w = r.to_string();
            break;
        }
    }
    w
}

fn stem_en(w: &str) -> String {
    let n = w.chars().count();
    if n <= 3 || !w.is_ascii() {
        return w.to_string();
    }
    let rules: &[(&str, &str, usize)] = &[("ies", "y", 2), ("sses", "ss", 2), ("ness", "", 3), ("ing", "", 3), ("ed", "", 3), ("ly", "", 3), ("es", "", 3), ("s", "", 3)];
    for (suf, rep, min) in rules {
        if let Some(r) = w.strip_suffix(suf) {
            if r.len() >= *min && !(*suf == "s" && (w.ends_with("ss") || w.ends_with("us") || w.ends_with("is"))) {
                let mut out = r.to_string();
                out.push_str(rep);
                // undouble: running -> run, stopped -> stop
                let b = out.as_bytes();
                if (*suf == "ing" || *suf == "ed") && b.len() >= 3 && b[b.len() - 1] == b[b.len() - 2] && !matches!(b[b.len() - 1], b'l' | b's' | b'z') {
                    out.pop();
                }
                return out;
            }
        }
    }
    w.to_string()
}

/// Stem a single already-normalized word according to its script.
pub fn stem(w: &str) -> String {
    if w.chars().any(is_arabic_char) {
        stem_ar(w)
    } else {
        stem_en(w)
    }
}

/// Words of the text, normalized but not stemmed and not filtered, with positions.
pub fn words(text: &str) -> Vec<(String, u32)> {
    let n = normalize(text);
    let mut out = vec![];
    let mut cur = String::new();
    let mut pos = 0u32;
    for c in n.chars().chain(std::iter::once(' ')) {
        if c.is_alphanumeric() {
            cur.push(c);
        } else if !cur.is_empty() {
            out.push((std::mem::take(&mut cur), pos));
            pos += 1;
        }
    }
    out
}

/// Index/query terms: stop words removed, remaining words stemmed. Positions keep the original word positions so
/// that phrase matching is still correct across removed stop words.
pub fn analyze(text: &str) -> Vec<Token> {
    words(text)
        .into_iter()
        .filter(|(w, _)| !is_stopword(w) && w.chars().count() > 1 || w.chars().all(|c| c.is_ascii_digit()) && !w.is_empty())
        .filter(|(w, _)| !is_stopword(w))
        .map(|(w, pos)| Token { term: stem(&w), pos })
        .collect()
}

/// Unique terms of a text (for overlap measures).
pub fn term_set(text: &str) -> std::collections::BTreeSet<String> {
    analyze(text).into_iter().map(|t| t.term).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn t(s: &str) -> Vec<String> {
        analyze(s).into_iter().map(|t| t.term).collect()
    }
    #[test]
    fn arabic_orthographic_variants_normalize_to_the_same_form() {
        assert_eq!(normalize("أَحْمَد"), normalize("احمد"));
        assert_eq!(normalize("مدرسة"), normalize("مدرسه"));
        assert_eq!(normalize("إسلام آمن"), "اسلام امن");
        assert_eq!(normalize("ســــلام"), "سلام");
        assert_eq!(normalize("رقم ١٢٣"), "رقم 123");
        assert_eq!(t("القراءة"), t("قراءة"));
    }
    #[test]
    fn arabic_definite_article_and_plural_endings_are_stripped_from_long_enough_words() {
        assert_eq!(t("المهندسون"), t("مهندس"));
        assert_eq!(t("بالمكتبة"), t("مكتبه"));
        assert_eq!(t("الكتب"), vec!["كتب"]);
        assert_eq!(t("ال"), Vec::<String>::new());
    }
    #[test]
    fn english_inflection_and_stop_words() {
        assert_eq!(t("The running dogs stopped"), vec!["run", "dog", "stop"]);
        assert_eq!(t("queries and policies"), vec!["query", "policy"]);
        assert_eq!(t("class glass"), vec!["class", "glass"]);
    }
    #[test]
    fn mixed_language_text_keeps_both_and_positions_survive_stop_words() {
        let a = analyze("deploy the خدمة الجديدة now");
        assert_eq!(a.iter().map(|x| x.term.as_str()).collect::<Vec<_>>(), vec!["deploy", "خدم", "جديد", "now"]);
        assert_eq!((a[0].pos, a[1].pos), (0, 2), "the stop word still occupies position 1");
    }
    #[test]
    fn numbers_are_kept() {
        assert_eq!(t("version 2 of port 8080"), vec!["version", "2", "port", "8080"]);
    }
}
