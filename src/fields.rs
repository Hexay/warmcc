//! `-Wunused-private-field`, which a precompiled header loses.
//!
//! Clang warns once a class has all its functions and none has used the field. It forgets which fields were still
//! unused when it saves a precompiled header, so this lists them from clang's syntax tree. If a source then defines
//! the missing functions (see `completes`) and does not seem to use such a field, it must be compiled normally.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{self, BufRead};

const KINDS: &[&str] = &[
    "AccessSpecDecl",
    "CXXConstructorDecl",
    "CXXConversionDecl",
    "CXXDestructorDecl",
    "CXXMethodDecl",
    "CXXRecordDecl",
    "CXXTryStmt",
    "ClassTemplateDecl",
    "ClassTemplatePartialSpecializationDecl",
    "ClassTemplateSpecializationDecl",
    "CompoundStmt",
    "DefaultConstructor",
    "Destructor",
    "FieldDecl",
    "FriendDecl",
    "FunctionDecl",
    "FunctionTemplateDecl",
    "UnusedAttr",
];

#[derive(Default)]
struct Class {
    name: String,
    depth: usize,
    private: bool,
    constructor_written: bool,
    fields: Vec<Field>,
    /// Address and name of each function that is not known to be defined.
    missing: Vec<(String, String)>,
    /// The same for friends, but a class has no address here.
    friends: Vec<(String, String)>,
}

struct Field {
    name: String,
    /// Of its type, if that is a class.
    class: Option<String>,
    exempt: bool,
    /// Whether its initializer does something, which is a use in a constructor that is written out.
    runs: bool,
}

#[derive(Default)]
struct Tree {
    open: Vec<Class>,
    done: Vec<Class>,
    /// Functions that got a body, by the address of any of their declarations.
    defined: HashSet<String>,
    /// How many classes have a name, and how many of them run code to start or end.
    classes: HashMap<String, (u32, u32)>,
    last_class: String,
    file: String,
    function: Option<(usize, Vec<String>)>,
    skipping: Option<usize>,
    in_field: Option<usize>,
}

/// One line for each field at risk: its name, and the functions its class still lacks, such as `A::f`. Takes clang's `-ast-dump`.
pub fn at_risk(mut dump: impl BufRead, system_files: &HashSet<String>) -> io::Result<String> {
    let (mut tree, mut line) = (Tree::default(), Vec::new());
    while dump.read_until(b'\n', &mut line)? > 0 {
        tree.read(line.trim_ascii_end(), system_files);
        line.clear();
    }
    tree.close(0);
    Ok(tree.lines().into_iter().collect())
}

impl Tree {
    /// A dump can have millions of lines, so those of no interest must cost next to nothing.
    fn read(&mut self, line: &[u8], system_files: &HashSet<String>) {
        let Some(start) = line.iter().position(u8::is_ascii_alphabetic) else { return };
        let (depth, node) = (start / 2, &line[start..]);
        let kind = &node[..node.iter().position(|b| *b == b' ').unwrap_or(node.len())];
        self.close(depth);
        let names_a_file = node.iter().take_while(|b| **b != b'\'').any(|b| matches!(b, b'/' | b'.'));
        let relevant =
            KINDS.iter().any(|k| k.as_bytes() == kind) || (self.in_field.is_some() && kind.ends_with(b"Expr"));
        if !names_a_file && !relevant {
            return;
        }
        let node = &*String::from_utf8_lossy(node);
        let kind = node.split(' ').next().unwrap_or_default();
        if names_a_file {
            self.follow_file(node);
        }
        if !relevant {
            return;
        }
        if matches!(kind, "DefaultConstructor" | "Destructor") {
            if node.contains(" non_trivial") {
                self.classes.entry(self.last_class.clone()).or_default().1 += 1;
            }
            return;
        }
        let before_type = node.split(" '").next().unwrap_or(node);
        // Clang 23 and later end some lines in a word such as `external-linkage`.
        let words: Vec<_> = before_type.split(' ').filter(|w| !w.ends_with("-linkage")).collect();
        let is_class = matches!(kind, "CXXRecordDecl" | "ClassTemplateSpecializationDecl");
        let name_at = words.iter().position(|w| matches!(*w, "class" | "struct" | "union"));
        let defines = is_class && words.contains(&"definition");
        if let Some(name) = name_at.and_then(|i| words.get(i + 1)).filter(|_| defines) {
            self.last_class = (*name).to_owned();
            self.classes.entry(self.last_class.clone()).or_default().0 += 1;
        }
        let addresses = || {
            let previous = words.iter().position(|w| *w == "prev").and_then(|i| words.get(i + 1));
            words.get(1).into_iter().chain(previous).map(|a| (*a).to_owned())
        };
        if defines {
            self.defined.extend(addresses());
        }
        if self.skipping.is_some() {
            self.template(kind, depth, node);
            return;
        }
        if matches!(kind, "ClassTemplateDecl" | "FunctionTemplateDecl" | "ClassTemplatePartialSpecializationDecl") {
            self.skipping = Some(depth);
            self.function = (kind == "FunctionTemplateDecl").then(|| (depth, addresses().collect()));
            let class = self.open.last_mut().filter(|c| self.function.is_some() && depth == c.depth + 1);
            if let Some(class) = class.filter(|_| !words.contains(&"implicit")) {
                let name = if before_type.contains(" operator") { "operator" } else { words.last().unwrap_or(&"") };
                class.missing.push((words[1].to_owned(), format!("{}::{name}", class.name)));
            }
            return;
        }
        if defines {
            let private = name_at.is_some_and(|i| words[i] == "class") && !system_files.contains(&self.file);
            self.open.push(Class { name: self.last_class.clone(), depth, private, ..Default::default() });
            return;
        }
        self.member(kind, depth, node, &words, system_files);
    }

    /// Looks for the body of a function template, two levels below it.
    fn template(&mut self, kind: &str, depth: usize, node: &str) {
        let Some((at, addresses)) = &self.function else { return };
        let ends = || node.rsplit('\'').next().unwrap_or_default().split(' ').any(|w| w == "delete" || w == "default");
        let has_body = depth == at + 2 && matches!(kind, "CompoundStmt" | "CXXTryStmt");
        if has_body || (depth == at + 1 && is_function(kind) && ends()) {
            self.defined.extend(addresses.iter().cloned());
        }
    }

    fn member(&mut self, kind: &str, depth: usize, node: &str, words: &[&str], system_files: &HashSet<String>) {
        let operator = words.iter().any(|w| w.starts_with("operator"));
        let name = words.last().filter(|n| !n.contains([':', '<', '>'])).map(|n| (*n).to_owned());
        let name = if operator { Some("operator".to_owned()) } else { name };
        let function = is_function(kind);
        if function {
            let before = |word: &str| words.iter().position(|w| *w == word).and_then(|i| words.get(i + 1));
            let addresses = words.get(1).into_iter().chain(before("prev")).map(|a| (*a).to_owned());
            self.function = Some((depth, addresses.collect()));
        }
        if let (Some((at, addresses)), "CompoundStmt" | "CXXTryStmt") = (&self.function, kind)
            && depth == at + 1
        {
            self.defined.extend(addresses.iter().cloned());
        }
        let inside_field = self.in_field.is_some_and(|at| depth > at);
        let Some(class) = self.open.last_mut() else { return };
        if inside_field && (kind == "UnusedAttr" || kind.ends_with("CallExpr") || kind == "CXXNewExpr") {
            let always = kind == "UnusedAttr";
            class
                .fields
                .last_mut()
                .into_iter()
                .for_each(|f| *(if always { &mut f.exempt } else { &mut f.runs }) = true);
        }
        if kind == "FunctionDecl" && depth == class.depth + 2 {
            class.friends.extend(name.clone().map(|n| (words[1].to_owned(), n)));
        }
        if depth != class.depth + 1 || words.contains(&"implicit") {
            return;
        }
        let quoted = node.split('\'').nth(1).unwrap_or_default();
        match kind {
            "AccessSpecDecl" => class.private = words.ends_with(&["private"]) && !system_files.contains(&self.file),
            // Declared here only, as for a private implementation.
            "CXXRecordDecl" => class.missing.extend(name.map(|n| (words[1].to_owned(), format!("+{n}")))),
            "FriendDecl" => class.friends.extend(last_name(quoted).map(|n| (String::new(), n))),
            "FieldDecl" if class.private && !words.contains(&"referenced") => {
                let Some(name) = name else { return };
                let of = node.rsplit('\'').nth(1).and_then(last_name);
                class.fields.push(Field { name, class: of, exempt: false, runs: false });
                self.in_field = Some(depth);
            }
            _ if function => {
                let ends = node.rsplit('\'').next().unwrap_or_default().split(' ').collect::<Vec<_>>();
                let settled = ["default", "delete", "pure"].iter().any(|w| ends.contains(w));
                let name = name.unwrap_or_default().replace('~', "");
                class.constructor_written |= kind == "CXXConstructorDecl" && !settled;
                if !settled || (kind == "CXXDestructorDecl" && ends.contains(&"pure")) {
                    class.missing.push((words[1].to_owned(), format!("{}::{name}", class.name)));
                }
            }
            _ => {}
        }
    }

    /// Ends everything that a node at this depth is not part of.
    fn close(&mut self, depth: usize) {
        self.skipping = self.skipping.filter(|at| depth > *at);
        self.in_field = self.in_field.filter(|at| depth > *at);
        while let Some(class) = self.open.pop_if(|c| depth <= c.depth) {
            // A class is only complete once those inside it are.
            if let Some(outer) = self.open.last_mut() {
                outer.missing.extend(class.missing.iter().cloned());
            }
            self.done.push(class);
        }
    }

    /// Clang names a file only where it differs from the last one it named.
    fn follow_file(&mut self, node: &str) {
        let Some((_, places)) = node.split_once(" <") else { return };
        for place in places.split(' ').take(4) {
            let mut parts = place.trim_matches(['<', '>', ',']).rsplitn(3, ':');
            let (Some(column), Some(line), Some(file)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
            if number(column) && number(line) && file != "line" && file != self.file {
                self.file = file.to_owned();
            }
        }
    }

    fn undefined(&self, functions: &[(String, String)]) -> Vec<String> {
        let missing = functions.iter().filter(|(address, _)| !self.defined.contains(address));
        missing.map(|(_, name)| name.clone()).collect()
    }

    /// What a friend still lacks: itself, or the functions of a class. `+A` stands for the definition of class `A`.
    fn missing_for(&self, friend: &(String, String)) -> Vec<String> {
        if !friend.0.is_empty() {
            return self.undefined(std::slice::from_ref(friend));
        }
        let same_name = self.done.iter().filter(|c| c.name == friend.1).map(|c| self.undefined(&c.missing));
        same_name.min_by_key(Vec::len).unwrap_or_else(|| vec![format!("+{}", friend.1)])
    }

    fn lines(&self) -> BTreeSet<String> {
        let runs_code = |c: &String| self.classes.get(c).is_some_and(|(all, active)| all == active);
        let mut out = BTreeSet::new();
        for class in &self.done {
            let mut missing = self.undefined(&class.missing);
            if missing.is_empty() {
                missing = class.friends.iter().flat_map(|f| self.missing_for(f)).collect();
            }
            missing.sort_unstable();
            missing.dedup();
            // Clang has already warned about a class that lacks nothing.
            if missing.is_empty() {
                continue;
            }
            let used = |f: &Field| f.exempt || (f.runs && class.constructor_written);
            for f in class.fields.iter().filter(|f| !used(f) && !f.class.as_ref().is_some_and(runs_code)) {
                out.insert(format!("{}\t{}\n", f.name, missing.join(" ")));
            }
        }
        out
    }
}

fn is_function(kind: &str) -> bool {
    matches!(kind, "FunctionDecl" | "CXXMethodDecl" | "CXXConstructorDecl" | "CXXDestructorDecl" | "CXXConversionDecl")
}

/// `T` in `const ns::T<int>[2]`, or nothing for a pointer or reference.
fn last_name(of_type: &str) -> Option<String> {
    let name = of_type.split(['<', '[']).next()?.trim_end();
    let name = name.rsplit([':', ' ']).next().filter(|n| !n.is_empty())?;
    (!of_type.ends_with(['*', '&'])).then(|| name.to_owned())
}

#[cfg(test)]
mod tests;
