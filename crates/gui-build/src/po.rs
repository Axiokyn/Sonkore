// SPDX-License-Identifier: GPL-3.0-or-later
//! The texts of the design in every language, from gettext's `.po` files.

use crate::lex::{Pos, Result, error};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Context and text.
type Key = (String, String);

#[derive(Default)]
pub struct Texts {
    /// Name, decimal separator and texts; the original language is not here.
    languages: Vec<(String, char, HashMap<Key, String>)>,
    pub used: Vec<Key>,
    at: HashMap<Key, u32>,
}

/// The languages that write 1.5; all others write 1,5.
const POINT: &[&str] =
    &["en", "ja", "zh", "ko", "th", "he", "hi", "bn", "ta", "te", "ur", "sw", "am", "ga", "cy", "mt", "my", "ne"];

fn separator(language: &str) -> char {
    let (l, region) = language.split_once(['_', '-']).unwrap_or((language, ""));
    let point = match (l, region) {
        ("es", "MX" | "US" | "GT" | "HN" | "NI" | "PA" | "PE" | "PR" | "SV" | "DO" | "CU" | "BZ" | "419") => true,
        ("de" | "it", "CH") | ("de", "LI") => true,
        ("en", "ZA" | "AT" | "BE" | "DE" | "DK" | "FI" | "NL" | "SE" | "SI") => false,
        _ => POINT.contains(&l),
    };
    if point { '.' } else { ',' }
}

impl Texts {
    /// Every `<language>.po` of a folder; the files it read.
    pub fn load(folder: &Path) -> Result<(Texts, Vec<PathBuf>)> {
        let here = |p: &Path| Pos { file: p.display().to_string().into(), line: 0, column: 0 };
        let list = match std::fs::read_dir(folder) {
            Ok(l) => l,
            Err(e) => return error(&here(folder), e.to_string()),
        };
        let mut files: Vec<_> =
            list.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "po")).collect();
        files.sort();
        let mut texts = Texts::default();
        for f in &files {
            let language = f.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let text = match std::fs::read_to_string(f) {
                Ok(t) => t,
                Err(e) => return error(&here(f), e.to_string()),
            };
            let all = read(&text, &f.display().to_string())?;
            texts.languages.push((language.clone(), separator(&language), all));
        }
        Ok((texts, files))
    }

    /// The number of a text.
    pub fn number(&mut self, context: &str, text: &str) -> u32 {
        let key = (context.to_string(), text.to_string());
        if let Some(i) = self.at.get(&key) {
            return *i;
        }
        let i = self.used.len() as u32;
        self.used.push(key.clone());
        self.at.insert(key, i);
        i
    }

    pub fn languages(&self) -> Vec<(String, u32)> {
        let others = self.languages.iter().map(|l| (l.0.clone(), l.1 as u32));
        std::iter::once((String::new(), '.' as u32)).chain(others).collect()
    }

    /// Each text used: the original and the one of each language.
    pub fn all(&self) -> Vec<Vec<Option<String>>> {
        let of = |k: &Key| {
            let others = self.languages.iter().map(|l| l.2.get(k).cloned());
            std::iter::once(Some(k.1.clone())).chain(others).collect()
        };
        self.used.iter().map(of).collect()
    }
}

fn read(text: &str, file: &str) -> Result<HashMap<Key, String>> {
    let mut all = HashMap::new();
    // What is being read: context, text, translation.
    let (mut entry, mut part, mut fuzzy) = ([String::new(), String::new(), String::new()], 0, false);
    let mut finish = |entry: &mut [String; 3], fuzzy: &mut bool| {
        let [context, text, to] = std::mem::take(entry);
        if !to.is_empty() && !text.is_empty() && !*fuzzy {
            all.insert((context, text), to);
        }
        *fuzzy = false;
    };
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        let at = Pos { file: file.into(), line: i as u32 + 1, column: 1 };
        if let Some(note) = line.strip_prefix('#') {
            // What is no longer used starts with `#~`; notes go before an entry.
            if part == 2 {
                finish(&mut entry, &mut fuzzy);
                part = 0;
            }
            fuzzy |= note.starts_with(',') && note.contains("fuzzy");
            continue;
        }
        let quoted = if line.starts_with('"') || line.is_empty() {
            line
        } else {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let next = match word {
                "msgctxt" => 0,
                "msgid" => 1,
                "msgstr" => 2,
                _ => return error(&at, format!("{word} is not supported")),
            };
            if part == 2 && next < 2 {
                finish(&mut entry, &mut fuzzy);
            }
            part = next;
            rest.trim()
        };
        if quoted.is_empty() {
            continue;
        }
        let Some(inside) = quoted.strip_prefix('"').and_then(|q| q.strip_suffix('"')) else {
            return error(&at, "a text between quotes was expected");
        };
        let mut letters = inside.chars();
        while let Some(c) = letters.next() {
            entry[part].push(match c {
                '\\' => match letters.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some(c) => c,
                    None => return error(&at, "nothing after “\\”"),
                },
                c => c,
            });
        }
    }
    finish(&mut entry, &mut fuzzy);
    Ok(all)
}
