//! `html"..."` literals: their tags are checked when the program is built,
//! and each `${...}` gets the [`Place`] it is in, which decides how its value
//! is written.
//!
//! At run time a `Html` is `{'$potion_html', Texts, Values}`: the literal's
//! fixed texts, one more than there are values, and between them the values,
//! each a binary (already escaped), a `Html`, a `Html.Renderable` struct, a
//! list of them or `none`. The texts are a constant of the module, so two
//! values made by one literal can be compared value by value. `Potion.html@`
//! (in lib/Html.potion) escapes the values, and `Html.to_string` joins it all
//! into a string, where it calls the structs' `render`.

use crate::ast::{HtmlLit, HtmlPiece, Type};
use crate::error::{CompileError, Result, Span};

/// Where a `${...}` is in an `html"..."`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Place {
    /// Between tags: `<b>${x}</b>`.
    Text,
    /// In an element that holds only text (`title`, `textarea`), or between
    /// an attribute's quotes: `class="row ${x}"`.
    Plain,
    /// The whole value of an attribute, without quotes: `disabled=${x}`. The
    /// value writes the attribute's name too, or nothing.
    Attribute(String, Kind),
    /// The start of a URL: `href="${x}/orders"`.
    UrlStart,
    /// A later part of a URL: `href="/orders/${x}"`.
    UrlPart,
    /// The same after `mailto:` or `tel:`, where `@` and `+` stay.
    AddressPart,
}

/// What an attribute's value is.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    /// `true` writes the name alone.
    Text,
    /// `true` and `false` are written: `aria-expanded="false"`.
    Word,
    Url,
}

impl Place {
    /// The function of `Potion.html@` that writes a value here.
    pub fn function(&self) -> &'static str {
        match self {
            Place::Text => "text",
            Place::Plain => "plain",
            Place::Attribute(_, Kind::Text) => "attribute",
            Place::Attribute(_, Kind::Word) => "word_attribute",
            Place::Attribute(_, Kind::Url) => "url_attribute",
            Place::UrlStart => "url",
            Place::UrlPart => "url_part",
            Place::AddressPart => "address_part",
        }
    }
}

pub fn html_type() -> Type {
    Type::Native("Html".into(), Vec::new())
}

/// Elements without an end tag.
const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// The other elements of HTML: `<div/>` does not close them.
const ELEMENTS: &str = " a abbr address article aside audio b bdi bdo blockquote body button canvas caption cite code colgroup data datalist dd del details dfn dialog div dl dt em fieldset figcaption figure footer form h1 h2 h3 h4 h5 h6 head header hgroup html i iframe ins kbd label legend li main map mark menu meter nav noscript object ol optgroup option output p picture pre progress q rp rt ruby s samp script search section select slot small span strong style sub summary sup table tbody td template textarea tfoot th thead time title tr u ul var video ";

/// Attributes that hold a URL (`data` only in an `object`).
const URLS: [&str; 10] = ["href", "src", "action", "formaction", "cite", "poster", "background", "manifest", "longdesc", "xlink:href"];

/// Attributes (beside `aria-*`) whose `false` is not the same as none.
const WORDS: [&str; 3] = ["contenteditable", "draggable", "spellcheck"];

/// The schemes a URL with a `${...}` may have.
const SCHEMES: [&str; 4] = ["http", "https", "mailto", "tel"];

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Char(char),
    /// The `${...}` with this number.
    Value(usize),
}

struct Scan {
    items: Vec<Item>,
    /// Where each item is, and after them the end's.
    at: Vec<Span>,
    i: usize,
    places: Vec<Option<Place>>,
    /// The items that a whole attribute's value writes itself.
    cut: Vec<std::ops::Range<usize>>,
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn fail<T>(message: impl Into<String>, at: Span) -> Result<T> {
    Err(CompileError::new(message.into(), at))
}

/// Checks the tags of a literal and gives each `${...}` its place; the text
/// of an attribute that a value writes whole leaves the literal's text.
pub fn check(lit: &mut HtmlLit, span: Span) -> Result<()> {
    if lit.checked {
        return Ok(());
    }
    let mut s = Scan { items: Vec::new(), at: Vec::new(), i: 0, places: Vec::new(), cut: Vec::new() };
    for piece in &lit.pieces {
        match piece {
            HtmlPiece::Text(t, spans) => {
                s.items.extend(t.chars().map(Item::Char));
                s.at.extend(spans);
            }
            HtmlPiece::Value { at, .. } => {
                s.items.push(Item::Value(s.places.len()));
                s.at.push(*at);
                s.places.push(None);
            }
        }
    }
    s.at.push(s.at.last().copied().unwrap_or(span));
    s.document()?;
    let mut values = std::mem::take(&mut lit.pieces).into_iter().filter(|p| matches!(p, HtmlPiece::Value { .. }));
    let (mut text, mut spans) = (String::new(), Vec::new());
    for (k, item) in s.items.iter().enumerate() {
        match item {
            _ if s.cut.iter().any(|r| r.contains(&k)) => {}
            Item::Char(c) => {
                text.push(*c);
                spans.push(s.at[k]);
            }
            Item::Value(n) => {
                lit.pieces.push(HtmlPiece::Text(std::mem::take(&mut text), std::mem::take(&mut spans)));
                let Some(HtmlPiece::Value { value, at, .. }) = values.next() else { unreachable!("a value for each `${{...}}`") };
                lit.pieces.push(HtmlPiece::Value { value, at, place: Some(s.places[*n].clone().expect("every value has a place")) });
            }
        }
    }
    lit.pieces.push(HtmlPiece::Text(text, spans));
    lit.checked = true;
    Ok(())
}

impl Scan {
    fn char_at(&self, i: usize) -> Option<char> {
        match self.items.get(i) {
            Some(Item::Char(c)) => Some(*c),
            _ => None,
        }
    }

    fn value_at(&self, i: usize) -> bool {
        matches!(self.items.get(i), Some(Item::Value(_)))
    }

    fn here(&self) -> Span {
        self.at[self.i.min(self.at.len() - 1)]
    }

    /// Whether the text at `i` is `word` (in lower case), in any case.
    fn starts(&self, i: usize, word: &str) -> bool {
        word.chars().enumerate().all(|(k, w)| self.char_at(i + k).is_some_and(|c| c.to_ascii_lowercase() == w))
    }

    fn skip_spaces(&mut self) {
        while self.char_at(self.i).is_some_and(is_space) {
            self.i += 1;
        }
    }

    fn place(&mut self, place: Place) {
        if let Some(Item::Value(n)) = self.items.get(self.i) {
            self.places[*n] = Some(place);
        }
    }

    /// A tag's name: letters, digits, `-`, `:`, `_` and `.`.
    fn name(&mut self) -> String {
        let mut name = String::new();
        while let Some(c) = self.char_at(self.i).filter(|c| c.is_alphanumeric() || matches!(c, '-' | ':' | '_' | '.')) {
            name.push(c);
            self.i += 1;
        }
        name
    }

    fn document(&mut self) -> Result<()> {
        // The open elements: their names as written, and where.
        let mut open: Vec<(String, Span)> = Vec::new();
        while self.i < self.items.len() {
            let at = self.here();
            if self.value_at(self.i) {
                self.place(Place::Text);
                self.i += 1;
            } else if self.char_at(self.i) != Some('<') {
                self.i += 1;
            } else if self.starts(self.i, "<!--") {
                self.i += 4;
                while !self.starts(self.i, "-->") {
                    if self.i >= self.items.len() {
                        return fail("this comment is not closed: end it with `-->`", at);
                    }
                    if self.value_at(self.i) {
                        return fail("`${...}` cannot be used in an HTML comment", self.here());
                    }
                    self.i += 1;
                }
                self.i += 3;
            } else if self.starts(self.i, "<!doctype") {
                while self.char_at(self.i) != Some('>') {
                    if self.value_at(self.i) {
                        return fail("`${...}` cannot be used in `<!doctype ...>`", self.here());
                    }
                    if self.i >= self.items.len() {
                        return fail("`<!doctype` is not closed with `>`", at);
                    }
                    self.i += 1;
                }
                self.i += 1;
            } else if self.char_at(self.i + 1) == Some('/') {
                self.i += 2;
                self.end_tag(&mut open, at)?;
            } else {
                self.i += 1;
                self.start_tag(&mut open, at)?;
            }
        }
        match open.pop() {
            Some((name, at)) => fail(format!("`<{name}>` is not closed: each `html\"...\"` closes the tags it opens (`</{name}>`)"), at),
            None => Ok(()),
        }
    }

    fn end_tag(&mut self, open: &mut Vec<(String, Span)>, at: Span) -> Result<()> {
        if self.value_at(self.i) {
            return fail("`${...}` cannot be a tag's name: pick between whole tags, as in `${big ? html\"<h1>...</h1>\" : html\"<h2>...</h2>\"}`", self.here());
        }
        let name = self.name();
        if name.is_empty() {
            return fail("a tag's name goes after `</` (to write a `<`, use `&lt;`)", at);
        }
        self.skip_spaces();
        if self.char_at(self.i) != Some('>') {
            return fail(format!("`</{name}` is not closed with `>`"), at);
        }
        self.i += 1;
        if VOID.contains(&name.to_ascii_lowercase().as_str()) {
            return fail(format!("`{name}` has no end tag: write `<{name}>` alone"), at);
        }
        match open.last() {
            Some((o, _)) if o.eq_ignore_ascii_case(&name) => {
                open.pop();
                Ok(())
            }
            Some((o, _)) if open.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) => fail(format!("`</{name}>` comes before the `</{o}>` of the `<{o}>` inside it"), at),
            Some((o, _)) => fail(format!("`</{name}>` closes nothing here: the open tag is `<{o}>`"), at),
            None => fail(format!("`</{name}>` closes nothing: each `html\"...\"` opens the tags it closes"), at),
        }
    }

    fn start_tag(&mut self, open: &mut Vec<(String, Span)>, at: Span) -> Result<()> {
        if self.value_at(self.i) {
            return fail("`${...}` cannot be a tag's name: pick between whole tags, as in `${big ? html\"<h1>...</h1>\" : html\"<h2>...</h2>\"}`", self.here());
        }
        if !self.char_at(self.i).is_some_and(|c| c.is_ascii_alphabetic()) {
            return fail("a tag's name goes right after `<`: to write a `<`, use `&lt;`", at);
        }
        let name = self.name();
        let tag = name.to_ascii_lowercase();
        let mut seen: Vec<String> = Vec::new();
        let closed = loop {
            let before = self.i;
            self.skip_spaces();
            match self.items.get(self.i) {
                None => return fail(format!("the tag `<{name}` is not closed with `>`"), at),
                Some(Item::Char('>')) => {
                    self.i += 1;
                    break false;
                }
                Some(Item::Char('/')) if self.char_at(self.i + 1) == Some('>') => {
                    self.i += 2;
                    break true;
                }
                Some(Item::Char(c @ ('/' | '=' | '"' | '\'' | '<'))) => {
                    return fail(format!("unexpected `{c}` in the tag `<{name}`: an attribute (`class=\"wide\"`) or `>` goes here"), self.here())
                }
                Some(Item::Value(_)) if before == self.i && seen.is_empty() => {
                    return fail("`${...}` cannot be a part of a tag's name: pick between whole tags, as in `${big ? html\"<h1>...</h1>\" : html\"<h2>...</h2>\"}`", self.here())
                }
                Some(Item::Value(_)) => return fail(ATTRIBUTE_NAME, self.here()),
                Some(Item::Char(_)) => self.attribute(&tag, before, &mut seen)?,
            }
        };
        if VOID.contains(&tag.as_str()) {
            return Ok(());
        }
        if closed {
            let foreign = open.iter().any(|(n, _)| n.eq_ignore_ascii_case("svg") || n.eq_ignore_ascii_case("math"));
            if !foreign && (tag.contains('-') || ELEMENTS.contains(&format!(" {tag} "))) {
                return fail(format!("`<{name}/>` does not close a `{name}` in HTML: write `<{name}></{name}>`"), at);
            }
            return Ok(());
        }
        open.push((name, at));
        let plain = matches!(tag.as_str(), "title" | "textarea");
        if plain || matches!(tag.as_str(), "script" | "style") {
            // Text up to the end tag: tags in it are no tags.
            let end = format!("</{tag}");
            while self.i < self.items.len() && !(self.starts(self.i, &end) && !self.char_at(self.i + end.len()).is_some_and(char::is_alphanumeric)) {
                if self.value_at(self.i) {
                    if !plain {
                        return fail(
                            if tag == "script" {
                                "`${...}` cannot be used in a `<script>`: put the value in an attribute (`data-id=\"${id}\"`) and read it from there (`element.dataset.id`)"
                            } else {
                                "`${...}` cannot be used in a `<style>`: pick a class with `class=\"${name}\"`"
                            },
                            self.here(),
                        );
                    }
                    self.place(Place::Plain);
                }
                self.i += 1;
            }
        }
        Ok(())
    }

    /// An attribute of a `<tag`; `before` is where the space before it starts.
    fn attribute(&mut self, tag: &str, before: usize, seen: &mut Vec<String>) -> Result<()> {
        let at = self.here();
        let mut written = String::new();
        while let Some(c) = self.char_at(self.i).filter(|c| !is_space(*c) && !matches!(c, '/' | '>' | '=' | '"' | '\'' | '<')) {
            written.push(c);
            self.i += 1;
        }
        if self.value_at(self.i) {
            return fail(ATTRIBUTE_NAME, self.here());
        }
        let name = written.to_ascii_lowercase();
        if seen.contains(&name) {
            return fail(format!("the attribute `{written}` is given twice: a browser keeps only the first"), at);
        }
        seen.push(name.clone());
        let after = self.i;
        self.skip_spaces();
        if self.char_at(self.i) != Some('=') {
            self.i = after;
            return Ok(());
        }
        self.i += 1;
        self.skip_spaces();
        let url = URLS.contains(&name.as_str()) || (name == "data" && tag == "object");
        let refused = if name.starts_with("on") {
            Some(format!("`${{...}}` cannot be used in `{written}`, which is a script: put the value in an attribute of its own (`data-id=\"${{id}}\"`) and read it from there (`element.dataset.id`)"))
        } else if name == "style" {
            Some("`${...}` cannot be used in `style`: pick a class with `class=\"${name}\"`".to_string())
        } else if name == "srcdoc" {
            Some("`${...}` cannot be used in `srcdoc`, which is a page of its own: give it a URL with `src`".to_string())
        } else {
            None
        };
        let quote = self.char_at(self.i).filter(|c| matches!(c, '"' | '\''));
        let Some(quote) = quote else {
            if self.value_at(self.i) {
                if let Some(why) = refused {
                    return fail(why, self.here());
                }
                let kind = match name.as_str() {
                    _ if url => Kind::Url,
                    n if n.starts_with("aria-") || WORDS.contains(&n) => Kind::Word,
                    _ => Kind::Text,
                };
                self.place(Place::Attribute(written.clone(), kind));
                self.cut.push(before..self.i);
                self.i += 1;
                match self.items.get(self.i) {
                    None | Some(Item::Char('>' | '/')) => return Ok(()),
                    Some(Item::Char(c)) if is_space(*c) => return Ok(()),
                    _ => return fail(format!("the value of `{written}` goes on after `${{...}}`: put it in quotes (`{written}=\"${{...}}...\"`)"), self.here()),
                }
            }
            let start = self.i;
            while let Some(c) = self.char_at(self.i).filter(|c| !is_space(*c) && *c != '>') {
                if matches!(c, '"' | '\'' | '<' | '=' | '`') {
                    return fail(format!("unexpected `{c}` in the value of `{written}`: put the value in quotes"), self.here());
                }
                self.i += 1;
            }
            if self.value_at(self.i) {
                return fail(format!("the value of `{written}` has text and a `${{...}}`: put it in quotes (`{written}=\"...${{...}}\"`)"), self.here());
            }
            if self.i == start {
                return fail(format!("`{written}=` needs a value"), at);
            }
            return Ok(());
        };
        let opened = self.here();
        self.i += 1;
        // The URL so far, up to its first `/`, `?` or `#`; `None` past that.
        let mut start = Some(String::new());
        let mut values = false;
        let mut address = false;
        loop {
            match self.items.get(self.i) {
                None => return fail(format!("the value of `{written}` is not closed with `{quote}`"), opened),
                Some(Item::Char(c)) if *c == quote => break,
                Some(Item::Char(c)) => {
                    if url {
                        match c {
                            '?' => {
                                address = false;
                                start = None;
                            }
                            '/' | '#' => start = None,
                            ':' if start.is_some() => {
                                let scheme = start.take().expect("some").trim().to_ascii_lowercase();
                                if values {
                                    return fail("a `:` after the `${...}` at the start of a URL would make the value its scheme: put the whole start (`https://host:8080`) in the value", self.here());
                                }
                                address = matches!(scheme.as_str(), "mailto" | "tel");
                                if !SCHEMES.contains(&scheme.as_str()) {
                                    // (Fine as long as no value comes.)
                                    let rest = (self.i..self.items.len()).take_while(|k| self.char_at(*k) != Some(quote)).find(|k| self.value_at(*k));
                                    if let Some(k) = rest {
                                        return fail(format!("`${{...}}` cannot be used in a `{scheme}:` URL, only in `http`, `https`, `mailto` and `tel` ones and in paths (`/orders/${{id}}`)"), self.at[k]);
                                    }
                                }
                            }
                            c => {
                                if let Some(s) = &mut start {
                                    s.push(*c);
                                }
                            }
                        }
                    }
                }
                Some(Item::Value(_)) => {
                    if let Some(why) = refused {
                        return fail(why, self.here());
                    }
                    let place = match &start {
                        _ if !url => Place::Plain,
                        Some(s) if s.trim().is_empty() && !values => Place::UrlStart,
                        _ if address => Place::AddressPart,
                        _ => Place::UrlPart,
                    };
                    self.place(place);
                    values = true;
                }
            }
            self.i += 1;
        }
        self.i += 1;
        Ok(())
    }
}

const ATTRIBUTE_NAME: &str = "`${...}` cannot be an attribute or its name: write the attribute with the value, as in `disabled=${closed}` (`true` writes it, `false` and `#none` leave it out)";

/// Whether a value of type `t` can be written at `place`.
pub fn writable(t: &Type, place: &Place, span: Span) -> Result<()> {
    let none = Type::AtomLit("none".into());
    let content = |m: &Type| *m == html_type() || matches!(m, Type::List(e) if e.members().iter().all(|m| *m == html_type() || *m == none) || **e == Type::Void);
    let scalar = |m: &Type| matches!(m, Type::String | Type::Int | Type::Int64 | Type::Float | Type::Bool | Type::Atom | Type::AtomLit(_)) || matches!(m, Type::Native(n, _) if n == "atom");
    let members = t.members();
    let Some(bad) = members.iter().find(|m| !scalar(m) && !(*place == Place::Text && content(m))) else { return Ok(()) };
    let option = members.contains(&none) && matches!(bad, Type::Tuple(ts) if ts.len() == 2 && ts[0] == Type::AtomLit("ok".into()));
    let hint = match bad {
        _ if option => "take the value out first, as in `${name ?? \"\"}`, or use `match`".to_string(),
        m if content(m) && matches!(place, Place::Plain) => "only text goes in an attribute, a `title` or a `textarea`".to_string(),
        m if content(m) => "only text goes in an attribute".to_string(),
        Type::Struct(..) if *place != Place::Text => "only text goes in an attribute, a `title` or a `textarea`: put in its fields (`${value.field}`)".to_string(),
        Type::List(_) => "write each element as `Html`, as in `${[x in xs -> html\"<li>${x}</li>\"]}`".to_string(),
        Type::Struct(..) => "put in its fields (`${value.field}`), or make it a `Html.Renderable`, whose `render` gives its `Html`".to_string(),
        _ if *place == Place::Text => "it takes `string`, numbers, `bool`, atoms, `Html`, `list<Html>` and `#none`".to_string(),
        _ => "it takes `string`, numbers, `bool`, atoms and `#none`".to_string(),
    };
    fail(format!("`${{...}}` cannot write {} `{t}` here: {hint}", crate::typecheck::article(&t.to_string())), span)
}
