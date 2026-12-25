//! Full names of the classes in clang's `-ast-dump`.

use crate::risks::full_name;
use crate::text::is_word;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Scopes {
    /// Open namespaces with their depth.
    namespaces: Vec<(usize, String)>,
    /// Full name of each namespace and class, by address.
    named: HashMap<String, String>,
    /// Inline namespaces are left out of full names, as in `std::hash` for `std::__1::hash`.
    inline: HashSet<String>,
    classes: HashSet<String>,
}

impl Scopes {
    pub fn open_namespace(&mut self, depth: usize, words: &[&str]) {
        let name = namespace_name(words);
        if words.contains(&"inline") && !name.is_empty() {
            self.inline.insert(name.to_owned());
        }
        self.namespaces.push((depth, name.to_owned()));
        let full = self.join(self.namespaces.iter().map(|(_, n)| &**n));
        self.named.insert(words[1].to_owned(), full);
    }

    pub fn close(&mut self, depth: usize) {
        while self.namespaces.pop_if(|(at, _)| depth <= *at).is_some() {}
    }

    /// The full name of a class in the class `around`, if any. One can also be declared outside of where it belongs, as
    /// in `struct n::A::B {`.
    pub fn name_class(&mut self, words: &[&str], class: &str, around: Option<&str>) -> String {
        let parent = parent(words).and_then(|p| self.named.get(p)).map(|p| &**p).or(around);
        let full = match parent {
            Some("") => class.to_owned(),
            Some(parent) => format!("{parent}::{class}"),
            None => self.join(self.namespaces.iter().map(|(_, n)| &**n).chain([class])),
        };
        self.named.insert(words[1].to_owned(), full.clone());
        self.classes.insert(words[1].to_owned());
        full
    }

    pub fn is_in_class(&self, words: &[&str]) -> bool {
        parent(words).is_some_and(|p| self.classes.contains(p))
    }

    /// The full name of a type as clang writes it.
    pub fn name_type(&self, of_type: &str) -> String {
        self.join(full_name(of_type).split("::"))
    }

    fn join<'a>(&self, names: impl Iterator<Item = &'a str>) -> String {
        names.filter(|n| !self.inline.contains(*n)).collect::<Vec<_>>().join("::")
    }
}

fn parent<'a>(words: &[&'a str]) -> Option<&'a str> {
    words.iter().position(|w| *w == "parent").and_then(|i| words.get(i + 1)).copied()
}

/// Empty for a namespace without a name. The line can go on after the name, as in `b nested`.
fn namespace_name<'a>(words: &[&'a str]) -> &'a str {
    let name = words.iter().rfind(|w| !matches!(**w, "inline" | "nested"));
    name.filter(|n| n.starts_with(is_word) && !n.contains(':')).copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_name_of_a_namespace() {
        let name = |line: &'static str| namespace_name(&line.split(' ').collect::<Vec<_>>());
        assert_eq!(name("NamespaceDecl 0x1 <h.h:1:1, col:9> col:7 b nested"), "b");
        assert_eq!(name("NamespaceDecl 0x1 <h.h:1:1, col:9> col:7 v1 inline"), "v1");
        assert_eq!(name("NamespaceDecl 0x1 <h.h:1:1, col:9> col:7"), "");
        assert_eq!(name("NamespaceDecl 0x1 <h.h:1:1, col:9> col:7 inline"), "");
    }
}
