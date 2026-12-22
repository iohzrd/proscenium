//! The texts the app shows, in the user's language.
//!
//! The English text is written where it is shown, inside a macro, and is the key under
//! which a translation is looked up:
//!
//! - `tr!("Refresh")`: a text.
//! - `tr!("Sync failed: {error}", error = e)`: a text with values. A translation places
//!   `{error}` where its sentence needs it. A value is anything with `Display`; format a
//!   number with a precision before passing it.
//! - `tr_n!("{n} reply", "{n} replies", n = count)`: a text that depends on a number,
//!   which is also the value of `{n}`; a number below zero counts as zero. It may take
//!   more values after `n`. English has two forms; a translation gives the forms its
//!   language has.
//! - `tr_as!("the button that publishes", "Post")`: a text that is also used with
//!   another meaning, so that a language with two words for it can tell them apart. The
//!   first argument says which meaning; the translation's key is `Post [the button that
//!   publishes]`.
//! - `tr_key!("Public")`: marks a text that is kept as a `&'static str`, as in a table,
//!   and translated where it is shown with `text(key)`.
//!
//! All of them return a `SharedString`, except `tr_key!`. Without a translation the
//! English text is shown.
//!
//! A translation is a JSON file in `client/locales`, named by its language (`de.json`,
//! `pt-BR.json`) and listed in `CATALOGS`: an object from each English text to its
//! translation, or for a text that depends on a number to an object of the forms the
//! language has (`zero`, `one`, `two`, `few`, `many`, `other`, as in Unicode's plural
//! rules; `category` knows which numbers take which). `client/locales/en.json` lists
//! every text of the app with its English value, to copy and translate; a test keeps it
//! complete, and `UPDATE_LOCALES=1 cargo test -p proscenium translate` writes it again.
//!
//! `init` chooses the language at start: the first of the system's languages that has a
//! translation. Not translated: the errors the node reports, the terms of use and the
//! privacy policy, and dates and clock times, which are written the en-US way.

use gpui_kit::SharedString;
use std::collections::HashMap;
use std::fmt::Display;
use std::sync::Arc;

/// The translations compiled into the app: a language tag and its JSON file.
const CATALOGS: &[(&str, &str)] = &[];

macro_rules! tr {
    ($text:literal) => {
        $crate::translate::text($text)
    };
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::translate::format(
            $text,
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),+],
        )
    };
}
pub(crate) use tr;

macro_rules! tr_n {
    ($one:literal, $other:literal, n = $n:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::translate::plural(
            $one,
            $other,
            u64::try_from($n).unwrap_or(0),
            &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),*],
        )
    };
}
pub(crate) use tr_n;

macro_rules! tr_as {
    ($meaning:literal, $text:literal) => {
        $crate::translate::text_as(concat!($text, " [", $meaning, "]"), $text)
    };
}
pub(crate) use tr_as;

macro_rules! tr_key {
    ($text:literal) => {
        $text
    };
}
pub(crate) use tr_key;

/// The forms a text that depends on a number can have, as Unicode's plural rules name
/// them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Category {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Category {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "zero" => Self::Zero,
            "one" => Self::One,
            "two" => Self::Two,
            "few" => Self::Few,
            "many" => Self::Many,
            "other" => Self::Other,
            _ => return None,
        })
    }
}

/// The form the whole number `n` takes in `language`, for the languages whose rule is
/// not the common one: `one` for 1 and `other` for the rest. A language is added here
/// with its first translation.
fn category(language: &str, n: u64) -> Category {
    let language = language.split(['-', '_']).next().unwrap_or(language);
    let (tens, hundreds) = (n % 10, n % 100);
    let few_by_last_digit = (2..=4).contains(&tens) && !(12..=14).contains(&hundreds);
    match language {
        "ja" | "zh" | "ko" | "vi" | "th" | "id" | "ms" => Category::Other,
        "fr" if n <= 1 => Category::One,
        "ru" | "uk" | "be" if tens == 1 && hundreds != 11 => Category::One,
        "ru" | "uk" | "be" | "pl" if few_by_last_digit => Category::Few,
        "ru" | "uk" | "be" => Category::Many,
        "pl" if n != 1 => Category::Many,
        "cs" | "sk" if (2..=4).contains(&n) => Category::Few,
        "ar" => match (n, hundreds) {
            (0, _) => Category::Zero,
            (1, _) => Category::One,
            (2, _) => Category::Two,
            (_, 3..=10) => Category::Few,
            (_, 11..=99) => Category::Many,
            _ => Category::Other,
        },
        _ if n == 1 => Category::One,
        _ => Category::Other,
    }
}

enum Entry {
    Text(SharedString),
    Forms(HashMap<Category, SharedString>),
}

/// The translations of one language.
struct Catalog {
    language: String,
    entries: HashMap<String, Entry>,
}

impl Catalog {
    fn parse(language: &str, json: &str) -> Result<Self, String> {
        let values: HashMap<String, serde_json::Value> =
            serde_json::from_str(json).map_err(|e| e.to_string())?;
        let mut entries = HashMap::new();
        for (key, value) in values {
            let entry = match value {
                serde_json::Value::String(text) => Entry::Text(text.into()),
                serde_json::Value::Object(forms) => {
                    let mut by_category = HashMap::new();
                    for (name, text) in forms {
                        let category = Category::named(&name)
                            .ok_or_else(|| format!("{key:?} has an unknown form {name:?}"))?;
                        let text = text
                            .as_str()
                            .ok_or_else(|| format!("the form {name:?} of {key:?} is no text"))?;
                        by_category.insert(category, SharedString::from(text.to_string()));
                    }
                    Entry::Forms(by_category)
                }
                _ => return Err(format!("{key:?} is neither a text nor its forms")),
            };
            entries.insert(key, entry);
        }
        Ok(Self {
            language: language.to_string(),
            entries,
        })
    }

    fn text(&self, key: &str) -> Option<SharedString> {
        match self.entries.get(key)? {
            Entry::Text(text) => Some(text.clone()),
            Entry::Forms(_) => None,
        }
    }

    fn form(&self, key: &str, n: u64) -> Option<SharedString> {
        match self.entries.get(key)? {
            Entry::Text(text) => Some(text.clone()),
            Entry::Forms(forms) => forms
                .get(&category(&self.language, n))
                .or_else(|| forms.get(&Category::Other))
                .cloned(),
        }
    }
}

// The language is the app's, so one for the process. Tests run side by side in one
// process, each on its own thread, so there a thread has its own.
#[cfg(not(test))]
static CURRENT: std::sync::RwLock<Option<Arc<Catalog>>> = std::sync::RwLock::new(None);
#[cfg(test)]
thread_local! {
    static CURRENT: std::cell::RefCell<Option<Arc<Catalog>>> =
        const { std::cell::RefCell::new(None) };
}

fn current() -> Option<Arc<Catalog>> {
    #[cfg(not(test))]
    return CURRENT.read().ok()?.clone();
    #[cfg(test)]
    CURRENT.with(|current| current.borrow().clone())
}

fn set_current(catalog: Option<Catalog>) {
    let catalog = catalog.map(Arc::new);
    #[cfg(not(test))]
    if let Ok(mut current) = CURRENT.write() {
        *current = catalog;
    }
    #[cfg(test)]
    CURRENT.with(|current| *current.borrow_mut() = catalog);
}

/// The compiled-in translation for the language tag `wanted` (`de-AT`): one for the same
/// tag, else one for its language (`de`).
fn catalog_for(wanted: &str) -> Option<(&'static str, &'static str)> {
    let wanted = wanted.replace('_', "-").to_lowercase();
    let language = wanted.split('-').next().unwrap_or(&wanted);
    let find = |tag: &str| {
        CATALOGS
            .iter()
            .copied()
            .find(|(name, _)| name.to_lowercase() == tag)
    };
    find(&wanted).or_else(|| find(language))
}

/// Show the app in the first of the system's languages that has a translation, and in
/// English if none has. A language before it that is English keeps English.
pub fn init() {
    for locale in sys_locale::get_locales() {
        if locale.to_lowercase().starts_with("en") {
            return;
        }
        let Some((language, json)) = catalog_for(&locale) else {
            continue;
        };
        match Catalog::parse(language, json) {
            Ok(catalog) => {
                log::info!("the app's language is {language}");
                set_current(Some(catalog));
            }
            Err(e) => log::error!("the translation {language} is not read: {e}"),
        }
        return;
    }
}

/// `text` in the app's language.
pub fn text(text: &'static str) -> SharedString {
    current()
        .and_then(|catalog| catalog.text(text))
        .unwrap_or(SharedString::new_static(text))
}

/// `text` in the app's language, translated under `key`, which also names its meaning.
pub fn text_as(key: &'static str, text: &'static str) -> SharedString {
    current()
        .and_then(|catalog| catalog.text(key))
        .unwrap_or(SharedString::new_static(text))
}

/// `template` in the app's language, with each `{name}` replaced by its value.
pub fn format(template: &'static str, values: &[(&str, &dyn Display)]) -> SharedString {
    fill(&text(template), template, values)
}

/// The form of a text for the number `n` in the app's language, with `{n}` replaced by
/// it and each other `{name}` by its value. `one` and `other` are the English forms;
/// `other` is the key of the translation.
pub fn plural(
    one: &'static str,
    other: &'static str,
    n: u64,
    values: &[(&str, &dyn Display)],
) -> SharedString {
    let english = if n == 1 { one } else { other };
    let form = current()
        .and_then(|catalog| catalog.form(other, n))
        .unwrap_or(SharedString::new_static(english));
    let mut with_n: Vec<(&str, &dyn Display)> = vec![("n", &n)];
    with_n.extend_from_slice(values);
    fill(&form, other, &with_n)
}

/// `template` with each `{name}` of `values` replaced. `english` is the text in the
/// source, which has to name every value.
fn fill(template: &str, english: &str, values: &[(&str, &dyn Display)]) -> SharedString {
    let mut filled = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        filled.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after.find('}').and_then(|end| {
            let name = &after[..end];
            let (_, value) = values.iter().find(|(known, _)| *known == name)?;
            Some((end, value))
        });
        match value {
            Some((end, value)) => {
                filled.push_str(&value.to_string());
                rest = &after[end + 1..];
            }
            None => {
                filled.push('{');
                rest = after;
            }
        }
    }
    filled.push_str(rest);
    debug_assert!(
        values
            .iter()
            .all(|(name, _)| english.contains(&format!("{{{name}}}"))),
        "{english:?} does not name every value it is given"
    );
    filled.into()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// Show this thread's texts with the translation `json` of `language`.
    pub(crate) fn translate_with(language: &str, json: &str) {
        set_current(Some(Catalog::parse(language, json).expect("a translation")));
    }

    #[test]
    fn a_text_is_shown_in_the_language_or_else_in_english() {
        assert_eq!(tr!("Refresh"), "Refresh");
        assert_eq!(
            tr!("Sync failed: {error}", error = "offline"),
            "Sync failed: offline"
        );
        assert_eq!(tr_n!("{n} reply", "{n} replies", n = 1), "1 reply");
        assert_eq!(tr_n!("{n} reply", "{n} replies", n = 0), "0 replies");
        assert_eq!(text(tr_key!("Public")), "Public");
        assert_eq!(tr_as!("the button that publishes", "Post"), "Post");

        translate_with(
            "de",
            r#"{
                "Refresh": "Aktualisieren",
                "Public": "Öffentlich",
                "Post": "Beitrag",
                "Post [the button that publishes]": "Veröffentlichen",
                "{count} of {limit} bytes": "Von {limit} Bytes sind {count} belegt",
                "{n} replies": { "one": "{n} Antwort", "other": "{n} Antworten" },
                "{n} posts by {name}": { "one": "Ein Beitrag von {name}" }
            }"#,
        );
        assert_eq!(tr!("Refresh"), "Aktualisieren");
        assert_eq!(text(tr_key!("Public")), "Öffentlich");
        // One English text with two meanings has two translations.
        assert_eq!(tr!("Post"), "Beitrag");
        assert_eq!(
            tr_as!("the button that publishes", "Post"),
            "Veröffentlichen"
        );
        // A translation orders the values as its sentence needs.
        assert_eq!(
            tr!("{count} of {limit} bytes", count = 12, limit = 100),
            "Von 100 Bytes sind 12 belegt"
        );
        assert_eq!(tr_n!("{n} reply", "{n} replies", n = 1usize), "1 Antwort");
        assert_eq!(tr_n!("{n} reply", "{n} replies", n = 5u32), "5 Antworten");
        assert_eq!(
            tr_n!(
                "{n} post by {name}",
                "{n} posts by {name}",
                n = 1,
                name = "Bea"
            ),
            "Ein Beitrag von Bea"
        );
        // A form the translation lacks, and a text it lacks, are shown in English.
        assert_eq!(
            tr_n!(
                "{n} post by {name}",
                "{n} posts by {name}",
                n = 3,
                name = "Bea"
            ),
            "3 posts by Bea"
        );
        assert_eq!(
            tr!("Sync failed: {error}", error = "offline"),
            "Sync failed: offline"
        );
        // Braces that name no value stay.
        assert_eq!(tr!("{a} and {b}", a = "{b}"), "{b} and {b}");
    }

    #[test]
    fn a_number_takes_the_form_its_language_gives_it() {
        use Category::*;
        let forms = |language: &str, numbers: &[u64]| -> Vec<Category> {
            numbers.iter().map(|n| category(language, *n)).collect()
        };
        assert_eq!(forms("de", &[0, 1, 2, 21]), [Other, One, Other, Other]);
        assert_eq!(forms("pt-BR", &[1, 2]), [One, Other]);
        assert_eq!(forms("fr", &[0, 1, 2]), [One, One, Other]);
        assert_eq!(forms("ja", &[1, 2]), [Other, Other]);
        assert_eq!(
            forms("ru", &[1, 2, 5, 11, 12, 21, 22, 25]),
            [One, Few, Many, Many, Many, One, Few, Many]
        );
        assert_eq!(
            forms("pl", &[1, 2, 5, 12, 21, 22]),
            [One, Few, Many, Many, Many, Few]
        );
        assert_eq!(forms("cs", &[1, 2, 4, 5]), [One, Few, Few, Other]);
        assert_eq!(
            forms("ar", &[0, 1, 2, 3, 10, 11, 99, 100, 102, 103]),
            [Zero, One, Two, Few, Few, Many, Many, Other, Other, Few]
        );
    }

    #[test]
    fn a_translation_is_found_by_its_tag_or_its_language() {
        // No translation is compiled in yet, so nothing is found.
        assert!(CATALOGS.iter().all(|(name, _)| catalog_for(name).is_some()));
        assert!(catalog_for("xx-YY").is_none());
        for (language, json) in CATALOGS {
            Catalog::parse(language, json).expect("a translation that is read");
        }
    }

    /// A Rust string literal at the start of `source`, after white space: its value and
    /// what follows it.
    fn literal(source: &str) -> Option<(String, &str)> {
        let source = source.trim_start();
        let mut chars = source.strip_prefix('"')?.char_indices();
        let body = &source[1..];
        let mut value = String::new();
        while let Some((at, c)) = chars.next() {
            match c {
                '"' => return Some((value, &body[at + 1..])),
                '\\' => match chars.next()?.1 {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    '\\' => value.push('\\'),
                    '"' => value.push('"'),
                    '\'' => value.push('\''),
                    // A line that ends in a backslash continues after the next line's
                    // indentation.
                    '\n' => {
                        let rest = &body[at + 2..];
                        let skipped = rest.len() - rest.trim_start().len();
                        for _ in 0..rest[..skipped].chars().count() {
                            chars.next();
                        }
                    }
                    'u' => {
                        let rest = &body[at + 2..];
                        let end = rest.find('}')?;
                        let code = u32::from_str_radix(rest.strip_prefix('{')?.get(..end - 1)?, 16);
                        value.push(char::from_u32(code.ok()?)?);
                        for _ in 0..=end {
                            chars.next();
                        }
                    }
                    other => panic!("an escape \\{other} the template reader does not know"),
                },
                c => value.push(c),
            }
        }
        None
    }

    /// What a macro's texts are.
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        /// One text.
        Text,
        /// A meaning, then the text.
        Meaning,
        /// The text for one, then for another number.
        Number,
    }

    /// The Rust files under `dir`.
    fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("the source directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path);
            }
        }
    }

    /// Every text the app's source gives to `tr!`, `tr_n!` and `tr_key!`, with its
    /// English value, as the JSON of a translation.
    fn template() -> String {
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut texts: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        for file in files {
            if file.ends_with("translate.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&file).expect("a source file");
            // Comments may name the macros.
            let code: String = source
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            for (name, kind) in [
                ("tr!(", Kind::Text),
                ("tr_key!(", Kind::Text),
                ("tr_as!(", Kind::Meaning),
                ("tr_n!(", Kind::Number),
            ] {
                let mut rest = code.as_str();
                while let Some(at) = rest.find(name) {
                    let before = rest[..at].chars().next_back();
                    rest = &rest[at + name.len()..];
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let (first, after) = literal(rest)
                        .unwrap_or_else(|| panic!("{name} without a text in {file:?}"));
                    if kind == Kind::Text {
                        texts.insert(first.clone(), first.into());
                        continue;
                    }
                    let after = after.trim_start().strip_prefix(',').unwrap_or(after);
                    let (second, _) = literal(after)
                        .unwrap_or_else(|| panic!("{name} without two texts in {file:?}"));
                    if kind == Kind::Meaning {
                        texts.insert(format!("{second} [{first}]"), second.into());
                    } else {
                        let forms = serde_json::json!({ "one": first, "other": second });
                        texts.insert(second, forms);
                    }
                }
            }
        }
        let mut json = serde_json::to_string_pretty(&texts).expect("JSON");
        json.push('\n');
        json
    }

    /// `client/locales/en.json` lists every text of the app. Run with `UPDATE_LOCALES=1`
    /// to write it again after texts changed.
    #[test]
    fn the_template_lists_every_text() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales/en.json");
        let template = template();
        if std::env::var_os("UPDATE_LOCALES").is_some() {
            std::fs::write(&path, &template).expect("writing the template");
        }
        let stored = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            stored == template,
            "client/locales/en.json does not list the app's texts as they are now; write \
             it again with `UPDATE_LOCALES=1 cargo test -p proscenium translate`"
        );
        // Each text is its own English translation.
        Catalog::parse("en", &template).expect("a template that is read");
    }
}
