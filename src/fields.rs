//! `-Wunused-private-field`, which a precompiled header loses.
//!
//! Clang warns once a class has all its functions and none has used the field. It forgets which fields were still
//! unused when it saves a precompiled header, so this lists them from clang's syntax tree. If a source then defines
//! the missing functions and does not use such a field (see `completes`), it must be compiled normally.

use crate::copies::Copies;
use crate::risks::{is_function, last_name};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{self, BufRead};

const KINDS: &str = "AccessSpecDecl CXXConstructorDecl CXXConversionDecl CXXDestructorDecl CXXMethodDecl CXXRecordDecl \
    CXXTryStmt ClassTemplateDecl ClassTemplatePartialSpecializationDecl ClassTemplateSpecializationDecl \
    CompoundStmt DefaultConstructor Destructor FieldDecl FriendDecl FunctionDecl FunctionTemplateDecl \
    NamespaceDecl UnusedAttr";

#[derive(Default)]
struct Class {
    name: String,
    /// The outermost class around it, or itself, with its namespaces.
    path: String,
    depth: usize,
    private: bool,
    is_copied: bool,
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
    address: String,
    referenced: bool,
}

#[derive(Default)]
struct Tree {
    copies: Copies,
    open: Vec<Class>,
    done: Vec<Class>,
    /// Addresses of functions with a body.
    defined: HashSet<String>,
    /// How many classes have a name, and how many of them run code to start or end.
    classes: HashMap<String, (u32, u32)>,
    last_runs_code: bool,
    last_class: String,
    /// With their depth.
    namespaces: Vec<(usize, String)>,
    /// How many classes have a field of a name.
    field_names: HashMap<String, u32>,
    /// Classes that may be declared again after their definition.
    redeclared: HashSet<String>,
    file: String,
    function: Option<(usize, Vec<String>)>,
    skipping: Option<usize>,
    in_field: Option<usize>,
}

/// One line for each field at risk; see `risks::Risk`. Takes the lines of clang's `-ast-dump`, and shows them to `see` too.
pub fn at_risk(
    mut dump: impl BufRead,
    system_files: &HashSet<String>,
    mut see: impl FnMut(&[u8]),
) -> io::Result<String> {
    let (mut tree, mut line) = (Tree::default(), Vec::new());
    while dump.read_until(b'\n', &mut line)? > 0 {
        see(&line);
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
        if self.copies.read(depth, kind, node)
            && self.skipping.is_none()
            && let Some(class) = self.open.last_mut()
        {
            class.is_copied = true;
        }
        let names_a_file = node.iter().take_while(|b| **b != b'\'').any(|b| matches!(b, b'/' | b'.'));
        let relevant =
            KINDS.split(' ').any(|k| k.as_bytes() == kind) || (self.in_field.is_some() && kind.ends_with(b"Expr"));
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
            if node.contains(" non_trivial") && !std::mem::replace(&mut self.last_runs_code, true) {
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
            self.last_runs_code = false;
            self.classes.entry(self.last_class.clone()).or_default().0 += 1;
        }
        let addresses = || {
            let previous = words.iter().position(|w| *w == "prev").and_then(|i| words.get(i + 1));
            words.get(1).into_iter().chain(previous).map(|a| (*a).to_owned())
        };
        if defines {
            self.defined.extend(addresses());
        }
        if kind == "NamespaceDecl" {
            let name = words.last().filter(|n| n.starts_with(crate::text::is_word) && !n.contains(':'));
            let name = name.filter(|n| !matches!(**n, "inline" | "nested")).unwrap_or(&"");
            self.namespaces.push((depth, (*name).to_owned()));
            return;
        }
        if kind == "FriendDecl" {
            self.redeclared.extend(node.split('\'').nth(1).and_then(last_name));
        } else if is_class && !defines && words.contains(&"prev") {
            self.redeclared.extend(words.last().map(|n| (*n).to_owned()));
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
            let own = || self.namespaces.iter().map(|(_, n)| n).chain([&self.last_class]).cloned().collect::<Vec<_>>();
            let path = self.open.first().map_or_else(|| own().join("::"), |outer| outer.path.clone());
            self.open.push(Class { name: self.last_class.clone(), path, depth, private, ..Default::default() });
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
        // One whose initializer does something is used only if a constructor runs that, which is not known here.
        if inside_field && kind == "UnusedAttr" {
            class.fields.last_mut().into_iter().for_each(|f| f.exempt = true);
        }
        if kind == "FunctionDecl" && depth == class.depth + 2 {
            class.friends.extend(name.clone().map(|n| (words[1].to_owned(), n)));
        }
        if depth != class.depth + 1 || words.contains(&"implicit") {
            return;
        }
        if let (Some(name), "FieldDecl") = (&name, kind) {
            *self.field_names.entry(name.clone()).or_default() += 1;
        }
        let quoted = node.split('\'').nth(1).unwrap_or_default();
        match kind {
            "AccessSpecDecl" => class.private = words.ends_with(&["private"]) && !system_files.contains(&self.file),
            // Declared here only, as for a private implementation.
            "CXXRecordDecl" => class.missing.extend(name.map(|n| (words[1].to_owned(), format!("+{n}")))),
            "FriendDecl" => class.friends.extend(last_name(quoted).map(|n| (String::new(), n))),
            "FieldDecl" if class.private => {
                let Some(name) = name else { return };
                let of = node.rsplit('\'').nth(1).and_then(last_name);
                let (address, referenced) = (words[1].to_owned(), words.contains(&"referenced"));
                class.fields.push(Field { name, class: of, exempt: false, address, referenced });
                self.in_field = Some(depth);
            }
            _ if function => {
                let ends = node.rsplit('\'').next().unwrap_or_default().split(' ').collect::<Vec<_>>();
                let settled = ["default", "delete", "pure"].iter().any(|w| ends.contains(w));
                let name = name.unwrap_or_default().replace('~', "");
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
        while self.namespaces.pop_if(|(at, _)| depth <= *at).is_some() {}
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
        functions.iter().filter(|f| !self.defined.contains(&f.0)).map(|f| f.1.clone()).collect()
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
            if missing.is_empty() {
                continue; // Clang has already warned.
            }
            let is_inside = class.path.rsplit("::").next() != Some(&*class.name);
            let hidden = is_inside || class.is_copied || self.redeclared.contains(&class.name);
            let hidden = if hidden { "hidden" } else { "shown" };
            let rest = format!("{}\t{}\t{}\t{hidden}", missing.join(" "), class.path, class.name);
            let unused = |f: &&Field| !f.referenced || (class.is_copied && !self.copies.is_used(&f.address));
            let exempt = |f: &&Field| f.exempt || f.class.as_ref().is_some_and(runs_code);
            for f in class.fields.iter().filter(unused).filter(|f| !exempt(f)) {
                let shared = if self.field_names.get(&f.name).is_some_and(|n| *n > 1) { "shared" } else { "own" };
                out.insert(format!("{}\t{rest}\t{shared}\n", f.name));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;
