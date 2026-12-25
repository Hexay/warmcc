//! `-Wunused-private-field`, which a precompiled header loses.
//!
//! Clang warns once a class has all its functions and none has used the field. It forgets which fields were still
//! unused when it saves a precompiled header, so this lists them from clang's syntax tree. If a source then defines
//! the missing functions and does not use such a field (see `completes`), it must be compiled normally.

use crate::copies::Copies;
use crate::declared::{Names, namespace_name, operator_in};
use crate::missing::{Definitions, Friend, Parts};
use crate::risks::{class_of, is_function, last_name};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{self, BufRead};

const KINDS: &str = "AccessSpecDecl CXXConstructorDecl CXXConversionDecl CXXDestructorDecl CXXMethodDecl CXXRecordDecl \
    CXXTryStmt ClassTemplateDecl ClassTemplatePartialSpecializationDecl ClassTemplateSpecializationDecl \
    CompoundStmt DefaultConstructor Destructor EnumConstantDecl FieldDecl FriendDecl FunctionDecl FunctionTemplateDecl \
    NamespaceDecl TypeAliasDecl TypedefDecl VarDecl UnusedAttr";

#[derive(Default)]
struct Class {
    name: String,
    /// The outermost class around it, or itself, with its namespaces.
    path: String,
    depth: usize,
    private: bool,
    is_copied: bool,
    fields: Vec<Field>,
    parts: Parts,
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
    definitions: Definitions,
    /// How many classes have a name, and how many of them run code to start or end.
    classes: HashMap<String, (u32, u32)>,
    last_runs_code: bool,
    last_class: String,
    /// With their depth.
    namespaces: Vec<(usize, String)>,
    names: Names,
    /// Classes that may be declared again after their definition.
    redeclared: HashSet<String>,
    file: String,
    /// Depth and first declaration of the last function.
    function: Option<(usize, String)>,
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
        let first = self.definitions.read(&words);
        if defines {
            self.definitions.define(&first);
        }
        if kind == "NamespaceDecl" {
            self.namespaces.push((depth, namespace_name(&words).to_owned()));
            return;
        }
        self.names.read(kind, &words);
        if kind == "FriendDecl" {
            self.redeclared.extend(node.split('\'').nth(1).and_then(last_name));
        } else if is_class && !defines && words.contains(&"prev") {
            self.redeclared.extend(words.last().map(|n| (*n).to_owned()));
        }
        if is_class
            && !defines
            && !words.contains(&"implicit")
            && let Some(name) = name_at.and_then(|i| words.get(i + 1))
        {
            self.definitions.declare_class(&first, self.full_name(name));
        }
        if self.skipping.is_some() {
            self.template(kind, depth, node);
            return;
        }
        if matches!(kind, "ClassTemplateDecl" | "FunctionTemplateDecl" | "ClassTemplatePartialSpecializationDecl") {
            self.skipping = Some(depth);
            self.function = (kind == "FunctionTemplateDecl").then(|| (depth, first.clone()));
            let class = self.open.last_mut().filter(|c| self.function.is_some() && depth == c.depth + 1);
            if let Some(class) = class.filter(|_| !words.contains(&"implicit")) {
                let name = operator_in(before_type).unwrap_or_else(|| words[words.len() - 1].to_owned());
                class.parts.own.push((first, format!("{}::{name}", class.name)));
            }
            return;
        }
        if defines {
            let private = name_at.is_some_and(|i| words[i] == "class") && !system_files.contains(&self.file);
            // Clang names what is in a specialization `A<int>::x`.
            let is_special = kind == "ClassTemplateSpecializationDecl";
            let last = format!("{}{}", self.last_class, if is_special { "<" } else { "" });
            let own = || self.namespaces.iter().map(|(_, n)| n).chain([&last]).cloned().collect::<Vec<_>>();
            let path = self.open.first().map_or_else(|| own().join("::"), |outer| outer.path.clone());
            let parts = Parts { full_name: self.full_name(&self.last_class), address: first, ..Default::default() };
            self.open.push(Class { name: self.last_class.clone(), path, depth, private, parts, ..Default::default() });
            return;
        }
        self.member(kind, depth, node, &words, first, system_files);
    }

    fn full_name(&self, class: &str) -> String {
        let around = self.namespaces.iter().map(|(_, n)| &**n).chain(self.open.iter().map(|c| &*c.name));
        around.chain([class]).collect::<Vec<_>>().join("::")
    }

    /// Looks for the body of a function template, two levels below it.
    fn template(&mut self, kind: &str, depth: usize, node: &str) {
        let Some((at, first)) = &self.function else { return };
        let ends = || node.rsplit('\'').next().unwrap_or_default().split(' ').any(|w| w == "delete" || w == "default");
        let has_body = depth == at + 2 && matches!(kind, "CompoundStmt" | "CXXTryStmt");
        if has_body || (depth == at + 1 && is_function(kind) && ends()) {
            self.definitions.define(first);
        }
    }

    fn member(
        &mut self,
        kind: &str,
        depth: usize,
        node: &str,
        words: &[&str],
        first: String,
        system_files: &HashSet<String>,
    ) {
        let name = words.last().filter(|n| !n.contains([':', '<', '>'])).map(|n| (*n).to_owned());
        let name = operator_in(node.split(" '").next().unwrap_or(node)).or(name);
        let function = is_function(kind);
        if function {
            self.function = Some((depth, first.clone()));
        }
        if let (Some((at, first)), "CompoundStmt" | "CXXTryStmt") = (&self.function, kind)
            && depth == at + 1
        {
            self.definitions.define(first);
        }
        let inside_field = self.in_field.is_some_and(|at| depth > at);
        let Some(class) = self.open.last_mut() else { return };
        // One whose initializer does something is used only if a constructor runs that, which is not known here.
        if inside_field && kind == "UnusedAttr" {
            class.fields.last_mut().into_iter().for_each(|f| f.exempt = true);
        }
        if function && kind != "CXXConversionDecl" && depth == class.depth + 2 {
            class.parts.friends.extend(name.clone().map(|n| Friend::Function((first.clone(), n))));
        }
        if depth != class.depth + 1 || words.contains(&"implicit") {
            return;
        }
        let quoted = node.split('\'').nth(1).unwrap_or_default();
        match kind {
            "AccessSpecDecl" => class.private = words.ends_with(&["private"]) && !system_files.contains(&self.file),
            // Declared here only, as for a private implementation.
            "CXXRecordDecl" => class.parts.own.extend(name.map(|n| (first, format!("+{n}")))),
            "FriendDecl" if last_name(quoted).is_some() => {
                // With its full name last, as in `'class B':'n::B'`.
                let full = node.rsplit('\'').nth(1).unwrap_or_default();
                class.parts.friends.push(Friend::Class(full.to_owned()));
            }
            "FieldDecl" if class.private => {
                let Some(name) = name else { return };
                let of = node.rsplit('\'').nth(1).and_then(class_of);
                let (address, referenced) = (words[1].to_owned(), words.contains(&"referenced"));
                class.fields.push(Field { name, class: of, exempt: false, address, referenced });
                self.in_field = Some(depth);
            }
            _ if function => {
                let ends = node.rsplit('\'').next().unwrap_or_default().split(' ').collect::<Vec<_>>();
                let settled = ["default", "delete", "pure"].iter().any(|w| ends.contains(w));
                let name = name.unwrap_or_default().replace('~', "");
                if !settled || (kind == "CXXDestructorDecl" && ends.contains(&"pure")) {
                    class.parts.own.push((first, format!("{}::{name}", class.name)));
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
                outer.parts.own.extend(class.parts.own.iter().cloned());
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

    fn lines(&self) -> BTreeSet<String> {
        let runs_code = |c: &String| self.classes.get(c).is_some_and(|(all, active)| all == active);
        let all: Vec<_> = self.done.iter().map(|c| &c.parts).collect();
        let mut out = BTreeSet::new();
        for class in &self.done {
            let missing = class.parts.missing(&all, &self.definitions);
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
                let shared = if self.names.is_shared(&f.name) { "shared" } else { "own" };
                out.insert(format!("{}\t{rest}\t{shared}\n", f.name));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;
