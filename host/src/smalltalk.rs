//! Small talk and the memory curator: decisions that keep a greeting cheap and quiet.
//!
//! A greeting ("hello", "thanks", "مرحبا") needs no tools, no 17 KB working manual, no memory retrieval and no memory curator pass. The
//! rules here are deliberately strict (a few words, all of them pleasantries) so that a real request is never mistaken for small talk: any
//! other word, a digit, a path or a code character makes the message a normal request.

const WORDS: &[&str] = &[
    "hi",
    "hello",
    "hey",
    "hiya",
    "hola",
    "yo",
    "greetings",
    "thanks",
    "thank",
    "thx",
    "you",
    "ok",
    "okay",
    "bye",
    "goodbye",
    "good",
    "morning",
    "afternoon",
    "evening",
    "night",
    "how",
    "are",
    "is",
    "it",
    "going",
    "whats",
    "what",
    "s",
    "up",
    "sup",
    "there",
    "again",
    "salam",
    "مرحبا",
    "مرحبًا",
    "اهلا",
    "أهلا",
    "هلا",
    "السلام",
    "عليكم",
    "سلام",
    "شكرا",
    "شكراً",
    "صباح",
    "مساء",
    "الخير",
    "النور",
    "كيف",
    "حالك",
    "الحال",
    "يعطيك",
    "العافية",
    "تمام",
    "مع",
    "السلامة",
    "وعليكم",
    "ورحمة",
    "الله",
    "وبركاته",
    "اهلين",
    "أهلين",
    "يسلمو",
    "يسلمك",
];

/// True when the whole message is a greeting or a pleasantry (at most 6 words, every one of them in the pleasantry list).
pub fn is_small_talk(prompt: &str) -> bool {
    let cleaned: String = prompt
        .chars()
        .map(|c| {
            if c.is_alphabetic() {
                c.to_lowercase().next().unwrap_or(c)
            } else if c == '\'' || c == '’' {
                '\u{0}'
            } else {
                ' '
            }
        })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.is_empty() || words.len() > 6 || prompt.chars().count() > 60 {
        return false;
    }
    if prompt.chars().any(|c| c.is_ascii_digit() || matches!(c, '/' | '\u{5c}' | '`' | '{' | '}' | '(' | ')' | '<' | '>' | '=' | '$' | '#' | '@')) {
        return false;
    }
    words.iter().all(|w| WORDS.contains(&w.replace('\u{0}', "").as_str()))
}

/// Whether the post-run memory curator (a second model call) is worth running for this exchange. It is not for small talk, and not for a
/// short exchange in which no tool ran: there is nothing durable to learn from "hello". `exchange_chars` counts only the text of the person's
/// and the assistant's messages (not archive ids or other framing).
pub fn curator_worthwhile(prompt: &str, exchange_chars: usize, tools_used: bool) -> bool {
    if is_small_talk(prompt) {
        return false;
    }
    if tools_used {
        return true;
    }
    let user_words = prompt.split_whitespace().count();
    !(user_words <= 4 && exchange_chars < 160)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greetings_and_thanks_are_small_talk_in_two_languages() {
        for s in ["hello", "Hi!", "hey there", "good morning", "thanks", "Thank you!", "how are you", "what's up", "مرحبا", "السلام عليكم", "شكراً", "كيف حالك؟", "hello again"]
        {
            assert!(is_small_talk(s), "{s}");
        }
    }

    #[test]
    fn a_real_request_is_never_small_talk() {
        for s in [
            "hello, fix the bug in main.rs",
            "hi can you read src/lib.rs",
            "",
            "thanks, now delete the logs",
            "hello 2",
            "hey `ls`",
            "write a poem",
            "اشرح لي الكود",
            "hello how are you doing today my friend",
        ] {
            assert!(!is_small_talk(s), "{s}");
        }
    }

    #[test]
    fn the_curator_skips_small_talk_and_short_toolless_exchanges_but_not_real_work() {
        assert!(!curator_worthwhile("hello", 90, false));
        assert!(!curator_worthwhile("I prefer tabs", 120, false), "four words or fewer and a short reply: nothing to curate");
        assert!(curator_worthwhile("I prefer tabs over spaces in every project I own", 120, false));
        assert!(curator_worthwhile("fix it", 40, true), "a run that used tools may have taught something");
    }
}
