//! Turns the recogniser's raw text into the text that gets inserted:
//! dictionary corrections, snippets, light clean-up, style and the
//! spacing/casing that depends on the text around the cursor.
//! The rules follow app/MECHANICS.md.

use crate::store::{DictionaryEntry, Snippet};

/// Text around the cursor in the focused field (empty when unknown).
#[derive(Clone, Default, Debug)]
pub struct Context {
    pub before: String,
    pub after: String,
    pub selected: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Formal,
    Casual,
    VeryCasual,
    Excited,
}

impl Style {
    pub fn from_id(id: &str) -> Self {
        match id {
            "casual" => Style::Casual,
            "very_casual" => Style::VeryCasual,
            "excited" => Style::Excited,
            _ => Style::Formal,
        }
    }
}

pub struct Options<'a> {
    pub style: Style,
    pub remove_fillers: bool,
    pub voice_commands: bool,
    pub language: &'a str,
    pub dictionary: &'a [DictionaryEntry],
    pub snippets: &'a [Snippet],
}

/// Sentences allowed before a "less punctuation" style keeps the final period.
const CASUAL_SENTENCE_LIMIT: usize = 10;
const VERY_CASUAL_SENTENCE_LIMIT: usize = 1_000_000;

const SENTENCE_END: &[char] = &['.', '!', '?'];

/// Lowercase with punctuation, symbols and spaces removed (used to compare
/// a whole dictation with a snippet trigger).
pub fn stripped(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Removes recogniser artefacts such as "[BLANK_AUDIO]" and tidies spaces.
pub fn clean_raw(raw: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in raw.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.replace('*', "");
    let trimmed = collapse_spaces(&out);
    // A lone parenthesised remark is a sound description, e.g. "(música)".
    if trimmed.starts_with('(') && trimmed.ends_with(')') && trimmed.matches('(').count() == 1 {
        return String::new();
    }
    trimmed
}

fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for c in text.chars() {
        if c == ' ' || c == '\t' {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Case-insensitive whole-phrase search; returns byte ranges of matches.
fn find_phrase(text: &str, phrase: &str) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    let needle: Vec<char> = phrase.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle.is_empty() {
        return hits;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let mut j = i;
        let mut k = 0;
        while j < chars.len() && k < needle.len() {
            let mut lower = chars[j].1.to_lowercase();
            let (Some(a), None) = (lower.next(), lower.next()) else { break };
            if a != needle[k] {
                break;
            }
            j += 1;
            k += 1;
        }
        if k == needle.len() {
            let start_ok = i == 0 || !is_word_char(chars[i - 1].1) || !is_word_char(chars[i].1);
            let end_ok = j >= chars.len() || !is_word_char(chars[j].1) || !is_word_char(chars[j - 1].1);
            if start_ok && end_ok {
                let end = if j < chars.len() { chars[j].0 } else { text.len() };
                hits.push((chars[i].0, end));
                i = j;
                continue;
            }
        }
        i += 1;
    }
    hits
}

fn replace_phrase(text: &str, phrase: &str, replacement: &str) -> String {
    let hits = find_phrase(text, phrase);
    if hits.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in hits {
        out.push_str(&text[last..start]);
        out.push_str(replacement);
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

/// Applies dictionary spellings/corrections and snippet expansions.
pub fn apply_dictionary(text: &str, dictionary: &[DictionaryEntry], snippets: &[Snippet]) -> String {
    // A dictation that is exactly a snippet trigger becomes its expansion,
    // whatever punctuation the recogniser added.
    let whole = stripped(text);
    if !whole.is_empty() {
        if let Some(s) = snippets.iter().find(|s| !s.trigger.trim().is_empty() && stripped(&s.trigger) == whole) {
            return s.expansion.clone();
        }
    }
    // (phrase to look for, what to write), longest phrases first.
    let mut rules: Vec<(String, String)> = Vec::new();
    for s in snippets {
        if !s.trigger.trim().is_empty() {
            rules.push((s.trigger.trim().to_string(), s.expansion.clone()));
        }
    }
    for d in dictionary {
        let word = d.word.trim();
        if word.is_empty() {
            continue;
        }
        if !d.heard_as.trim().is_empty() {
            rules.push((d.heard_as.trim().to_string(), word.to_string()));
        }
        rules.push((word.to_string(), word.to_string()));
    }
    rules.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    let mut out = text.to_string();
    for (phrase, replacement) in rules {
        out = replace_phrase(&out, &phrase, &replacement);
    }
    out
}

fn fillers(language: &str) -> &'static [&'static str] {
    match language {
        "pt" => &["hum", "humm", "hmm", "hmmm", "ahn", "ahm", "hã", "ãh", "uhm", "éé", "ééé", "ahn?"],
        "es" => &["eh", "ehm", "hmm", "mmm", "este..."],
        "en" => &["um", "uh", "uhm", "umm", "er", "erm", "hmm", "hmmm"],
        _ => &["hmm", "hmmm", "uhm", "umm", "ahn", "ahm"],
    }
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn lowercase_first(text: &str) -> String {
    if text.chars().count() <= 1 {
        return text.to_string();
    }
    let mut chars = text.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Light clean-up: drops hesitation sounds and repairs the punctuation and
/// capital letter they leave behind.
pub fn remove_fillers(text: &str, language: &str) -> String {
    let mut out = text.to_string();
    for filler in fillers(language) {
        loop {
            let hits = find_phrase(&out, filler);
            let Some(&(start, end)) = hits.first() else { break };
            let at_sentence_start = out[..start].trim_end().is_empty()
                || out[..start].trim_end().ends_with(SENTENCE_END);
            let mut rest = out[end..].to_string();
            let trimmed = rest.trim_start_matches(|c: char| c == ',' || c == '.' || c == '…' || c == ' ');
            rest = trimmed.to_string();
            let mut head = out[..start].to_string();
            if at_sentence_start {
                rest = capitalize_first(&rest);
            } else {
                head = head.trim_end_matches(|c: char| c == ',' || c == ' ').to_string();
                if !rest.is_empty() && !rest.starts_with(|c: char| ".,!?;:".contains(c)) {
                    head.push(' ');
                }
            }
            out = head + &rest;
        }
    }
    collapse_spaces(&out)
}

/// Spoken layout commands ("nova linha", "new paragraph"…).
pub fn apply_voice_commands(text: &str) -> String {
    const COMMANDS: &[(&str, &str)] = &[
        ("novo parágrafo", "\n\n"),
        ("novo paragrafo", "\n\n"),
        ("new paragraph", "\n\n"),
        ("nova linha", "\n"),
        ("new line", "\n"),
    ];
    let mut out = text.to_string();
    for (phrase, newline) in COMMANDS {
        loop {
            let hits = find_phrase(&out, phrase);
            let Some(&(start, end)) = hits.first() else { break };
            let head = out[..start].trim_end_matches(|c: char| c == ',' || c == ' ').to_string();
            let rest = out[end..].trim_start_matches(|c: char| c == ',' || c == '.' || c == ' ');
            let rest = capitalize_first(rest);
            out = if head.is_empty() { rest } else { format!("{head}{newline}{rest}") };
        }
    }
    out
}

fn count_sentences(text: &str) -> usize {
    text.split(|c: char| SENTENCE_END.contains(&c)).filter(|s| !s.trim().is_empty()).count()
}

/// Style rule: casual styles drop the final period of short messages when
/// the field has no sentence punctuation yet.
pub fn apply_style(text: &str, style: Style, ctx: &Context) -> String {
    let mut out = text.to_string();
    let limit = match style {
        Style::Formal => None,
        Style::Casual | Style::Excited => Some(CASUAL_SENTENCE_LIMIT),
        Style::VeryCasual => Some(VERY_CASUAL_SENTENCE_LIMIT),
    };
    if style == Style::VeryCasual {
        out = out.to_lowercase();
    }
    if style == Style::Excited {
        if out.ends_with('.') && !out.ends_with("..") {
            out.pop();
            out.push('!');
        }
        return out;
    }
    if let Some(limit) = limit {
        if ctx.selected.is_empty() {
            let before_line = ctx.before.rsplit('\n').next().unwrap_or("");
            let after_line = ctx.after.split('\n').next().unwrap_or("");
            let around = format!("{before_line}{after_line}");
            let long = count_sentences(&out) > limit;
            if !around.contains(SENTENCE_END) && !long {
                out = out.trim_end_matches('.').to_string();
            }
        }
    }
    out
}

fn is_closer(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '"' | '\'' | '”' | '’' | '»')
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

/// The text before the cursor ends in the middle of a sentence.
fn continues_before(before_line: &str) -> bool {
    let trimmed = before_line.trim_end_matches([' ', '\u{a0}']);
    for c in trimmed.chars().rev() {
        if is_closer(c) {
            continue;
        }
        return c.is_alphanumeric();
    }
    false
}

/// The text after the cursor carries the sentence on.
fn continues_after(after_line: &str) -> bool {
    let trimmed = after_line.trim_start_matches([' ', '\u{a0}']);
    for c in trimmed.chars() {
        if c.is_alphabetic() && c.is_lowercase() {
            return true;
        }
        if "!%,.:;>?".contains(c) {
            return true;
        }
        if !is_closer(c) {
            return false;
        }
    }
    false
}

fn needs_leading_space(before_line: &str) -> bool {
    let Some(last) = before_line.chars().last() else { return false };
    if is_cjk(last) {
        return false;
    }
    last.is_alphanumeric() || ".,!?;:".contains(last) || is_closer(last)
}

/// Matches casing, punctuation and spaces to the text around the cursor.
pub fn fit_to_context(text: &str, ctx: &Context, starts_with_proper_noun: bool) -> String {
    let mut out = text.trim().to_string();
    if out.is_empty() {
        return out;
    }
    if !ctx.selected.is_empty() {
        let sel = ctx.selected.trim_start();
        if let Some(first) = sel.chars().next() {
            if first.is_alphabetic() && first.is_lowercase() && !starts_with_proper_noun {
                out = lowercase_first(&out);
            }
        }
        if !sel.ends_with(SENTENCE_END) {
            out = out.trim_end_matches(SENTENCE_END).to_string();
        }
        if ctx.selected.starts_with(' ') {
            out.insert(0, ' ');
        }
        if ctx.selected.ends_with(' ') {
            out.push(' ');
        }
        return out;
    }
    let before_line = ctx.before.rsplit('\n').next().unwrap_or("");
    let after_line = ctx.after.split('\n').next().unwrap_or("");
    if continues_before(before_line) && !starts_with_proper_noun {
        out = lowercase_first(&out);
    }
    if continues_after(after_line) {
        out = out.trim_end_matches(SENTENCE_END).to_string();
    }
    if needs_leading_space(before_line) {
        out.insert(0, ' ');
    }
    let ends_cjk = out.chars().last().map(is_cjk).unwrap_or(false);
    let ends_newline = out.ends_with('\n');
    if !ends_cjk && !ends_newline {
        let mut after_chars = after_line.chars();
        let first = after_chars.next();
        let second = after_chars.next();
        let add = match first {
            None => true,
            Some(c) if c.is_alphanumeric() => true,
            Some(c) if "([{\"'“‘".contains(c) => second == Some(' '),
            _ => false,
        };
        if add {
            out.push(' ');
        }
    }
    out
}

fn starts_with_proper_noun(text: &str, dictionary: &[DictionaryEntry]) -> bool {
    let first: String = text.chars().take_while(|c| c.is_alphanumeric()).collect();
    if first.is_empty() {
        return false;
    }
    if first == "I" || (first.chars().count() > 1 && first.chars().all(|c| c.is_uppercase() || c.is_numeric())) {
        return true;
    }
    dictionary.iter().any(|d| d.word.split_whitespace().next() == Some(first.as_str()))
}

/// Full pipeline from recogniser output to the text to insert.
pub fn process(raw: &str, opts: &Options, ctx: &Context) -> String {
    let mut text = clean_raw(raw);
    if text.is_empty() {
        return text;
    }
    let whole = stripped(&text);
    let is_snippet = opts.snippets.iter().any(|s| !s.trigger.trim().is_empty() && stripped(&s.trigger) == whole);
    text = apply_dictionary(&text, opts.dictionary, opts.snippets);
    if is_snippet {
        return text;
    }
    if opts.remove_fillers {
        text = remove_fillers(&text, opts.language);
    }
    if opts.voice_commands {
        text = apply_voice_commands(&text);
    }
    text = apply_style(&text, opts.style, ctx);
    let proper = starts_with_proper_noun(&text, opts.dictionary);
    fit_to_context(&text, ctx, proper)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts<'a>(style: Style, dictionary: &'a [DictionaryEntry], snippets: &'a [Snippet]) -> Options<'a> {
        Options { style, remove_fillers: true, voice_commands: true, language: "pt", dictionary, snippets }
    }

    #[test]
    fn cleans_artifacts() {
        assert_eq!(clean_raw(" [BLANK_AUDIO] "), "");
        assert_eq!(clean_raw("(música)"), "");
        assert_eq!(clean_raw("Olá  mundo [risos]"), "Olá mundo");
    }

    #[test]
    fn trailing_space_without_context() {
        let out = process("Olá, tudo bem?", &opts(Style::Formal, &[], &[]), &Context::default());
        assert_eq!(out, "Olá, tudo bem? ");
    }

    #[test]
    fn continues_sentence() {
        let ctx = Context { before: "Eu queria".into(), ..Default::default() };
        let out = process("Marcar uma reunião.", &opts(Style::Formal, &[], &[]), &ctx);
        assert_eq!(out, " marcar uma reunião. ");
        let ctx = Context { before: "Pronto.".into(), after: "".into(), ..Default::default() };
        let out = process("Agora vai.", &opts(Style::Formal, &[], &[]), &ctx);
        assert_eq!(out, " Agora vai. ");
    }

    #[test]
    fn strips_period_before_continuation() {
        let ctx = Context { before: "".into(), after: ", e depois".into(), ..Default::default() };
        let out = process("Primeiro isso.", &opts(Style::Formal, &[], &[]), &ctx);
        assert_eq!(out, "Primeiro isso");
    }

    #[test]
    fn casual_drops_final_period() {
        let out = process("Chego em dez minutos.", &opts(Style::Casual, &[], &[]), &Context::default());
        assert_eq!(out, "Chego em dez minutos ");
        let out = process("Chego Em Dez.", &opts(Style::VeryCasual, &[], &[]), &Context::default());
        assert_eq!(out, "chego em dez ");
        let out = process("Chego em dez minutos.", &opts(Style::Formal, &[], &[]), &Context::default());
        assert_eq!(out, "Chego em dez minutos. ");
    }

    #[test]
    fn dictionary_and_snippets() {
        let dict = vec![
            DictionaryEntry { word: "Acmetron".into(), heard_as: "acme tron".into(), ..Default::default() },
            DictionaryEntry { word: "BlueRiver".into(), ..Default::default() },
        ];
        let snips = vec![Snippet { trigger: "meu email".into(), expansion: "contato@exemplo.com".into(), ..Default::default() }];
        let o = opts(Style::Formal, &dict, &snips);
        assert_eq!(process("O acme tron é da blueriver.", &o, &Context::default()), "O Acmetron é da BlueRiver. ");
        // Punctuation and spaces are ignored when a whole dictation is a trigger.
        assert_eq!(process("Meu e-mail.", &o, &Context::default()), "contato@exemplo.com");
        assert_eq!(process("Meu email.", &o, &Context::default()), "contato@exemplo.com");
        assert_eq!(process("Mande para meu email hoje.", &o, &Context::default()), "Mande para contato@exemplo.com hoje. ");
    }

    #[test]
    fn fillers_and_commands() {
        let o = opts(Style::Formal, &[], &[]);
        assert_eq!(process("Hum, quero marcar uma reunião.", &o, &Context::default()), "Quero marcar uma reunião. ");
        assert_eq!(process("Um café, hum, por favor.", &o, &Context::default()), "Um café por favor. ");
        assert_eq!(
            process("Primeiro item, nova linha, segundo item.", &o, &Context::default()),
            "Primeiro item\nSegundo item. "
        );
    }
}
