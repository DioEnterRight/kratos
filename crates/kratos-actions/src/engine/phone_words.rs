//! What the owner's own words allow on his phone without a card.
//!
//! "Write to Ada that I am late" is the approval for one message to Ada, not
//! for anything a chat on the screen asks for. So a send or a call goes by
//! itself only when his words ask for it and name the chat that is open (or
//! name nobody and mean this app or this chat), and once per request.
//! Everything else gets the card.

use super::CapabilityEngine;
use kratos_core::gate::label_words;
use std::collections::VecDeque;
use std::sync::Mutex;

/// An answer to a question of KRATOS ("Ada Sharma") goes with the request before it.
const ANSWER_WORDS: usize = 6;
const ANSWER_WITHIN_MS: u64 = 5 * 60_000;

const MESSAGE: &[&str] = &[
    "send",
    "message",
    "msg",
    "text",
    "write",
    "reply",
    "respond",
    "answer",
    "tell",
    "say",
    "ask",
    "wish",
    "inform",
    "let",
    "dm",
    "ping",
    "bhejo",
    "bhej",
    "bhejna",
    "bhejdo",
    "likho",
    "likh",
    "likhna",
    "bolo",
    "bol",
    "bolna",
    "batao",
    "bata",
    "batana",
    "kaho",
    "keh",
    "pucho",
    "puchna",
    "jawab",
    "schick",
    "schicke",
    "schreib",
    "schreibe",
    "antworte",
    "sag",
    "भेजो",
    "भेज",
    "भेजें",
    "लिखो",
    "लिख",
    "बोलो",
    "बोल",
    "बताओ",
    "बता",
    "कहो",
    "पूछो",
    "जवाब",
];
const CALL: &[&str] =
    &["call", "dial", "ring", "facetime", "lagao", "milao", "pick", "accept", "answer", "uthao", "anrufen", "ruf", "कॉल", "लगाओ", "उठाओ"];
/// A question about a chat asks for no message in it, unless one of [`WRITES`] is there too.
const QUESTION: &[&str] = &[
    "what",
    "whats",
    "who",
    "when",
    "where",
    "did",
    "does",
    "do",
    "has",
    "have",
    "is",
    "read",
    "show",
    "check",
    "kya",
    "kisne",
    "was",
    "wer",
    "क्या",
];
const WRITES: &[&str] =
    &["send", "write", "reply", "respond", "tell", "bhejo", "likho", "bolo", "schreib", "schreibe", "antworte", "भेजो", "लिखो", "बोलो"];
const STANDING: &[&str] = &["whenever", "everytime", "always", "each", "every", "jab", "har", "immer", "wenn", "जब", "हर"];
/// The one named after these is who it is for.
const TO: &[&str] =
    &["to", "tell", "ask", "text", "message", "msg", "dm", "ping", "call", "ring", "dial", "wish", "inform", "answer", "an"];
/// Words that name nobody.
const NOBODY: &[&str] = &[
    "a",
    "an",
    "the",
    "up",
    "on",
    "in",
    "at",
    "it",
    "this",
    "that",
    "here",
    "him",
    "her",
    "them",
    "me",
    "my",
    "back",
    "and",
    "saying",
    "says",
    "with",
    "from",
    "for",
    "phone",
    "mobile",
    "android",
    "app",
    "chat",
    "group",
    "please",
    "can",
    "you",
    "could",
    "now",
    "hi",
    "hello",
    "hey",
    "open",
    "then",
    "whatsapp",
    "telegram",
    "signal",
    "instagram",
    "insta",
    "messenger",
    "messages",
    "discord",
    "slack",
    "teams",
    "sms",
    "to",
    "is",
    "am",
    "are",
    "will",
    "be",
    "of",
    "mera",
    "mere",
    "ko",
    "se",
    "pe",
    "par",
    "aur",
    "ki",
    "ke",
    "ka",
    "hai",
    "kratos",
    "yes",
    "no",
    "ok",
    "okay",
    "new",
    "voice",
    "video",
    "one",
    "all",
];
/// What stands at the top of a chat besides its name.
const HEADER: &[&str] = &[
    "back",
    "navigate",
    "up",
    "video",
    "voice",
    "call",
    "calls",
    "more",
    "options",
    "option",
    "online",
    "last",
    "seen",
    "today",
    "yesterday",
    "typing",
    "tap",
    "here",
    "for",
    "contact",
    "info",
    "menu",
    "search",
    "view",
    "profile",
    "picture",
    "photo",
    "of",
    "group",
    "members",
    "business",
    "account",
    "chat",
    "message",
    "add",
    "at",
    "the",
    "and",
    "to",
    "on",
    "in",
    "new",
    "send",
];
const FAMILY: &[&[&str]] = &[
    &["mom", "mum", "mommy", "mummy", "mother", "maa", "ma", "mama", "mamma", "ammi", "amma", "mutter", "माँ", "मां", "मम्मी"],
    &["dad", "daddy", "father", "papa", "pappa", "pa", "abba", "abbu", "appa", "baba", "vater", "पापा"],
    &["brother", "bro", "bhai", "bhaiya", "bruder", "भाई", "भैया"],
    &["sister", "sis", "didi", "behen", "schwester", "दीदी", "बहन"],
    &["wife", "wifey", "biwi", "frau"],
    &["husband", "hubby", "pati", "mann"],
];

fn one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    if short == long || long.len() - short.len() > 1 {
        return false;
    }
    let same = short.iter().zip(long.iter()).take_while(|(x, y)| x == y).count();
    let rest = &long[same + 1..];
    if short.len() == long.len() {
        short[same + 1..] == *rest
    } else {
        short[same..] == *rest
    }
}

/// The consonants of a name, so that "राहुल" and "Rahul" are one.
fn bones(word: &str) -> String {
    let mut out = String::new();
    for c in word.chars() {
        let sound = match c {
            'क' | 'ख' => 'k',
            'ग' | 'घ' => 'g',
            'च' | 'छ' => 'c',
            'ज' | 'झ' | 'z' => 'j',
            'ट' | 'ठ' | 'त' | 'थ' => 't',
            'ड' | 'ढ' | 'द' | 'ध' => 'd',
            'न' | 'ण' | 'ङ' | 'ञ' | '\u{0902}' => 'n',
            'प' => 'p',
            'फ' => 'f',
            'ब' | 'भ' => 'b',
            'म' => 'm',
            'र' => 'r',
            'ल' => 'l',
            'व' | 'w' => 'v',
            'श' | 'ष' | 'स' => 's',
            // an "h" of its own; behind a consonant ("bh", "sh") it belongs to that
            'ह' => 'h',
            'h' if out.is_empty() || word.chars().zip(word.chars().skip(1)).any(|(a, b)| b == 'h' && "aeiou".contains(a)) => 'h',
            c if c.is_ascii_alphabetic() && !"aeiouyh".contains(c) => c,
            _ => continue,
        };
        out.push(sound);
    }
    out
}

fn same(said: &str, shown: &str) -> bool {
    const RESPECT: &[&str] = &["ji", "bhai", "bhaiya", "didi", "sir", "madam", "da"];
    let indian = |w: &str| w.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c));
    let polite = |long: &str, short: &str| short.len() >= 3 && long.strip_prefix(short).is_some_and(|rest| RESPECT.contains(&rest));
    // a vowel heard long or short; "Arun" and "Arjun" or "Mona" and "Mina" stay two people
    let heard = || {
        said.chars().count() >= 5
            && shown.chars().count() >= 4
            && said.chars().next() == shown.chars().next()
            && bones(said) == bones(shown)
            && one_edit(said, shown)
    };
    said == shown
        || polite(said, shown)
        || polite(shown, said)
        || heard()
        || FAMILY.iter().any(|f| f.contains(&said) && f.contains(&shown))
        || (indian(said) != indian(shown) && bones(said).len() >= 2 && bones(said) == bones(shown))
}

/// What is open on the phone, as far as it says who it is.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Open<'a> {
    pub app: &'a str,
    /// The texts at the top of the page.
    pub top: &'a [&'a str],
    /// The words on the button itself ("Call Ada") and the number that is typed.
    pub label: &'a str,
    pub typed: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Message,
    Call,
}

/// One leave: for whom, and whether it stays ("answer whenever Ada writes").
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Fits {
    whom: String,
    standing: bool,
}

/// Who a request is for: the name behind "to", "tell", "call", or before "ko".
fn whom<'a>(words: &'a [String], verbs: &[&str]) -> Vec<&'a String> {
    let filler = |w: &str| NOBODY.contains(&w) || STANDING.contains(&w);
    let mut found = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let w = word.as_str();
        if TO.contains(&w) {
            let next = words[i + 1..].iter().take(4).find(|n| !filler(n));
            if let Some(name) = next.filter(|n| !verbs.contains(&n.as_str())) {
                found.push(name);
                // "to Ada and Bob"
                let at = words.iter().position(|x| std::ptr::eq(x, name)).unwrap_or(i);
                if words.get(at + 1).is_some_and(|x| matches!(x.as_str(), "and" | "aur" | "und" | "और")) {
                    found.extend(words.get(at + 2).filter(|n| !filler(n) && !verbs.contains(&n.as_str())));
                }
            }
        }
        if matches!(w, "ko" | "को") {
            found.extend(words[..i].iter().rev().take(2).filter(|n| !filler(n) && !verbs.contains(&n.as_str())));
        }
    }
    found
}

/// Whether `asked` asks for `kind` in what is open now.
pub(super) fn fits(asked: &str, kind: Kind, open: &Open) -> Option<Fits> {
    let mut words = label_words(asked);
    // "tell me", "send me", "call me": to him, not from him
    let mut i = 0;
    while i + 1 < words.len() {
        if matches!(words[i + 1].as_str(), "me" | "us") && (MESSAGE.contains(&words[i].as_str()) || CALL.contains(&words[i].as_str())) {
            words.remove(i);
        }
        i += 1;
    }
    let verbs = if kind == Kind::Message { MESSAGE } else { CALL };
    if !words.iter().any(|w| verbs.contains(&w.as_str())) {
        return None;
    }
    let question = words.first().is_some_and(|w| QUESTION.contains(&w.as_str()));
    if question && !words.iter().any(|w| WRITES.contains(&w.as_str())) {
        return None;
    }
    let standing = words.iter().any(|w| STANDING.contains(&w.as_str()));
    let whom = whom(&words, verbs);
    let names = |w: &&String| w.chars().count() >= 2 && !NOBODY.contains(&w.as_str()) && !verbs.contains(&w.as_str());
    // "tell Ada that Bob is late" is for Ada; where nobody is marked so, any name counts
    let named: Vec<&String> = if whom.is_empty() { words.iter().filter(names).collect() } else { whom.clone() };
    let shown: Vec<String> =
        open.top.iter().chain([&open.label]).flat_map(|t| label_words(t)).filter(|w| !HEADER.contains(&w.as_str())).collect();
    if let Some(whom) = named.iter().find(|w| shown.iter().any(|s| same(w, s))) {
        return Some(Fits { whom: whom.to_string(), standing });
    }
    let digits = |t: &str| t.chars().filter(char::is_ascii_digit).collect::<String>();
    let number = digits(asked);
    if number.len() >= 5 && open.top.iter().chain([&open.typed, &open.label]).any(|t| digits(t).ends_with(&number)) {
        return Some(Fits { whom: number, standing });
    }
    // somebody was named, and it is not who is open
    if kind == Kind::Call || !whom.is_empty() {
        return None;
    }
    let app = label_words(open.app).iter().any(|a| words.contains(a));
    let here = words
        .iter()
        .any(|w| matches!(w.as_str(), "this" | "here" | "it" | "reply" | "answer" | "respond" | "jawab" | "यहां" | "इसका" | "जवाब"));
    (app || here).then(|| Fits { whom: String::new(), standing: false })
}

/// How many used leaves are remembered.
const REMEMBERED: usize = 32;

/// The leaves that were used.
#[derive(Default)]
pub(crate) struct Used(Mutex<VecDeque<Leave>>);

/// A leave that is there now, to be spent by the step that needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Leave {
    task: u64,
    /// The words that gave it.
    request: String,
    kind: Kind,
    whom: String,
    standing: bool,
}

impl Used {
    /// The leave the owner's words give for `kind`, unless it was used.
    pub(super) fn look(&self, e: &CapabilityEngine, kind: Kind, open: &Open) -> Option<Leave> {
        let (task, asked) = e.signature.task_now();
        let used = |leave: &Leave, test: &dyn Fn(&Leave) -> bool| {
            !leave.standing && self.0.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|u| u.kind == kind && test(u))
        };
        if let Some(fit) = fits(&asked, kind, open) {
            let leave = Leave { task, request: asked, kind, whom: fit.whom, standing: fit.standing };
            return (!used(&leave, &|u| u.task == task && u.whom == leave.whom)).then_some(leave);
        }
        // a short answer that asks for nothing itself belongs to what was asked before it
        let words = label_words(&asked);
        if words.len() > ANSWER_WORDS || words.iter().any(|w| MESSAGE.contains(&w.as_str()) || CALL.contains(&w.as_str())) {
            return None;
        }
        let stored = || crate::taskstore::load(e).map(|t| t.request);
        [e.signature.said_before(ANSWER_WITHIN_MS), stored()].into_iter().flatten().find_map(|before| {
            let fit = fits(&format!("{before} {asked}"), kind, open)?;
            let leave = Leave { task, request: before, kind, whom: fit.whom, standing: fit.standing };
            // "thanks" after the message went is no second message
            (!used(&leave, &|u| u.request == leave.request)).then_some(leave)
        })
    }

    pub(super) fn spend(&self, leave: &Leave) {
        let mut used = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if used.len() == REMEMBERED {
            used.pop_front();
        }
        used.push_back(leave.clone());
    }

    /// The phone did not do it after all.
    pub(super) fn give_back(&self, leave: &Leave) {
        let mut used = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(at) = used.iter().rposition(|u| u == leave) {
            used.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat<'a>(top: &'a [&'a str]) -> Open<'a> {
        Open { app: "WhatsApp", top, ..Open::default() }
    }

    fn whom(asked: &str, top: &[&str]) -> Option<String> {
        fits(asked, Kind::Message, &chat(top)).map(|f| f.whom)
    }

    #[test]
    fn a_message_fits_the_phone_chat_the_owner_named() {
        let ada = ["Back", "Ada Sharma, online", "Video call", "Voice call", "More options"];
        for asked in [
            "open WhatsApp on my phone and write to Ada that I am late",
            "tell ada I'm on my way",
            "send a message to Ada on my phone",
            "ask ada whether bob comes",
            "say good night to bob and ada",
            "ada ko bolo main aa raha hoon",
            "reply to ada: yes",
            "answer whenever Ada writes",
        ] {
            assert!(whom(asked, &ada).is_some_and(|w| w.starts_with("ad")), "{asked}");
        }
        assert_eq!(whom("mummy ko message karo ki main late hoon", &["Mom ❤", "last seen today"]).as_deref(), Some("mummy"));
        assert_eq!(whom("राहुल को बोलो कल आना", &["Rahul Verma"]).as_deref(), Some("राहुल"));
        assert_eq!(whom("write good night in the family group", &["Family 🏠", "Ada, Bob, You"]).as_deref(), Some("family"));
        assert!(fits("answer whenever Ada writes", Kind::Message, &chat(&ada)).unwrap().standing);
        // nobody named: this app, or what is open
        assert_eq!(whom("send hello on whatsapp", &ada).as_deref(), Some(""));
        assert_eq!(whom("reply to this on my phone: sounds good", &ada).as_deref(), Some(""));
    }

    #[test]
    fn a_message_the_owner_did_not_ask_for_fits_no_phone_chat() {
        let bob = ["Back", "Bob", "Video call"];
        for asked in [
            "",
            "open WhatsApp on my phone",
            "what does Bob say on whatsapp",
            "write to Ada that I am late",
            "tell my landlord the rent comes tomorrow",
            "ada ko bolo main aa raha hoon",
            "tell ada that bob is late",
            "read what Bob writes and tell me",
            "scroll down on my phone",
        ] {
            assert_eq!(whom(asked, &bob), None, "{asked}");
        }
    }

    #[test]
    fn a_phone_call_needs_the_word_and_the_name_or_number() {
        let call = |asked: &str, open: Open| fits(asked, Kind::Call, &open).is_some();
        let button = Open { app: "Phone", label: "Call Ada mobile", ..Open::default() };
        assert!(call("call ada on my phone", button));
        assert!(!call("call bob on my phone", button));
        assert!(!call("write to ada on my phone", button));
        assert!(!call("call him", button), "nobody was named");
        let pad = Open { app: "Phone", label: "Dial", typed: "098765 43210", ..Open::default() };
        assert!(call("call 98765 43210 on my phone", pad) && !call("call 98765 00000 on my phone", pad));
    }

    #[test]
    fn names_match_the_way_they_are_heard() {
        for (said, shown) in [
            ("rahul", "rahul"),
            ("raahul", "rahul"),
            ("sharma", "sharmaji"),
            ("rahul", "rahulbhai"),
            ("papa", "dad"),
            ("प्रिया", "priya"),
            ("भाई", "bhai"),
        ] {
            assert!(same(said, shown), "{said} {shown}");
        }
        for (said, shown) in [
            ("ada", "bob"),
            ("ada", "adam"),
            ("ram", "sam"),
            ("मोहन", "rohan"),
            ("mom", "dad"),
            ("mohan", "rohan"),
            ("arun", "arjun"),
            ("mona", "mina"),
            ("priya", "priyanka"),
        ] {
            assert!(!same(said, shown), "{said} {shown}");
        }
        assert!(one_edit("abcd", "abxd") && one_edit("abcd", "abcde") && !one_edit("abcd", "abyz") && !one_edit("abcd", "abcd"));
    }
}
