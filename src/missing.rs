//! What a class in clang's `-ast-dump` still lacks before clang can tell whether its private fields are used.

use std::collections::{HashMap, HashSet};

/// Stands for something that a source may bring in a way that is not known here. A name can follow, of a template that
/// clang can fill in for any use.
pub const UNKNOWN: &str = "?";

/// Which functions and classes are defined. Each has one address for every time that it is declared.
#[derive(Default)]
pub struct Definitions {
    first: HashMap<String, String>,
    defined: HashSet<String>,
    /// Address and full name of each class that is declared somewhere without its definition.
    classes: HashSet<(String, String)>,
    /// Full names of class templates that clang has filled in for some type.
    instances: HashSet<String>,
}

impl Definitions {
    /// The address of the first declaration of what this line declares.
    pub fn read(&mut self, words: &[&str]) -> String {
        let own = words.get(1).copied().unwrap_or_default();
        let previous = words.iter().position(|w| *w == "prev").and_then(|i| words.get(i + 1));
        let first = self.first_of(previous.copied().unwrap_or(own)).to_owned();
        if previous.is_some() {
            self.first.insert(own.to_owned(), first.clone());
        }
        first
    }

    fn first_of<'a>(&'a self, address: &'a str) -> &'a str {
        self.first.get(address).map_or(address, |first| first)
    }

    pub fn declare_class(&mut self, first: &str, full_name: String) {
        self.classes.insert((first.to_owned(), full_name));
    }

    pub fn add_instance(&mut self, full_name: String) {
        self.instances.insert(full_name);
    }

    pub fn define(&mut self, first: &str) {
        self.defined.insert(first.to_owned());
    }
}

/// A function or class by the address of its first declaration, with its name: `A::f`, `f`, or `+A` for a class.
pub type Part = (String, String);

pub enum Friend {
    Function(Part),
    Class {
        /// The full one, if clang tells.
        name: String,
        /// Such as `Access<A>`, which clang can fill in for any use.
        is_special: bool,
    },
}

#[derive(Default)]
pub struct Parts {
    /// With all namespaces and classes around it.
    pub full_name: String,
    pub address: String,
    pub own: Vec<Part>,
    pub friends: Vec<Friend>,
}

impl Parts {
    /// Nothing if clang has already looked at the fields.
    pub fn missing(&self, all: &[&Parts], definitions: &Definitions) -> Vec<String> {
        let mut missing = self.own_missing(all, definitions);
        if missing.is_empty() {
            missing = self.friends.iter().flat_map(|f| missing_for(f, &self.full_name, all, definitions)).collect();
        }
        missing.sort_unstable();
        missing.dedup();
        missing
    }

    fn own_missing(&self, all: &[&Parts], definitions: &Definitions) -> Vec<String> {
        let mut missing = Vec::new();
        for (address, name) in &self.own {
            if !definitions.defined.contains(address) {
                missing.push(name.clone());
            } else if name.starts_with('+') {
                let inner = all.iter().filter(|c| c.address == *address && !std::ptr::eq(**c, self));
                missing.extend(inner.flat_map(|c| c.own_missing(all, definitions)));
            }
        }
        missing
    }
}

fn missing_for(friend: &Friend, class: &str, all: &[&Parts], definitions: &Definitions) -> Vec<String> {
    let (name, is_special) = match friend {
        Friend::Function((address, name)) => {
            return if definitions.defined.contains(address) { Vec::new() } else { vec![name.clone()] };
        }
        Friend::Class { name, is_special } => (look_up(name, class, all, definitions), *is_special),
    };
    // More than one can have the name, such as specializations. Only what all of them lack is sure to be needed.
    let undefined = definitions.classes.iter().filter(|(a, n)| *n == name && !definitions.defined.contains(a));
    let whole = || vec![if is_special { instance_of(&name) } else { plus(&name) }];
    let instance = definitions.instances.get(&name).filter(|_| is_special);
    let undefined = undefined.map(|_| whole()).chain(instance.map(|_| whole()));
    let mut same = all.iter().filter(|c| c.full_name == name).peekable();
    if same.peek().is_none() {
        return whole();
    }
    let lacking = same.map(|c| c.own_missing(all, definitions)).filter(|missing| !missing.is_empty());
    let mut lacking = undefined.chain(lacking);
    let Some(mut common) = lacking.next() else { return Vec::new() };
    for other in lacking {
        common.retain(|name| other.contains(name));
    }
    if common.is_empty() { vec![UNKNOWN.to_owned()] } else { common }
}

pub fn instance_of(full_name: &str) -> String {
    format!("{UNKNOWN}{}", full_name.rsplit("::").next().unwrap_or_default())
}

fn plus(full_name: &str) -> String {
    format!("+{}", full_name.rsplit("::").next().unwrap_or_default())
}

/// The full name of what is called `name` in a class. Clang 24 only writes names as they are in the source.
fn look_up(name: &str, class: &str, all: &[&Parts], definitions: &Definitions) -> String {
    let exists =
        |full: &str| all.iter().any(|c| c.full_name == full) || definitions.classes.iter().any(|c| c.1 == full);
    let mut scope = class;
    while let Some((outer, _)) = scope.rsplit_once("::") {
        let full = format!("{outer}::{name}");
        if exists(&full) {
            return full;
        }
        scope = outer;
    }
    name.to_owned()
}
