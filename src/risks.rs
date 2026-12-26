//! What `fields` lists about private fields, and what clang prints about them after a source.

use crate::copies::Copies;
use crate::missing::UNKNOWN;
use std::collections::{HashMap, HashSet};

/// A line of `fields::at_risk`.
pub struct Risk<'a> {
    pub field: &'a str,
    /// What its class still lacks; see `missing`.
    pub missing: &'a str,
    pub path: &'a str,
    pub class: &'a str,
    /// Whether clang's pragma does not print it, as it is in another class or declared again later.
    pub is_hidden: bool,
    /// Whether another class has a field of this name.
    pub is_shared: bool,
}

impl<'a> Risk<'a> {
    /// What is in the names of all members, and in few others: `A::`, or `A<` for a specialization.
    pub fn filter(&self) -> String {
        let is_special = self.path.rsplit("::").next().and_then(|last| last.strip_suffix('<')) == Some(self.class);
        format!("{}{}", self.class, if is_special { "<" } else { "::" })
    }

    /// The templates it befriends that clang may have to fill in.
    pub fn instances(&self) -> Vec<String> {
        let names = self.missing.split(' ').filter_map(|part| part.strip_prefix(UNKNOWN));
        names.filter(|name| !name.is_empty()).map(str::to_owned).collect()
    }

    pub fn read(line: &'a str) -> Option<Self> {
        let [field, missing, path, class, hidden, shared] = *line.split('\t').collect::<Vec<_>>() else { return None };
        Some(Self { field, missing, path, class, is_hidden: hidden == "hidden", is_shared: shared == "shared" })
    }
}

/// The fields in the classes that clang printed, as class and name, with whether they are used. If clang wrote a copy
/// function of the class, only printed code tells. Members can also follow a line such as `Dumping n::A::x:`.
pub fn used_in(printed: &str) -> HashMap<(String, String), bool> {
    let (mut out, mut fields, mut open) = (HashMap::new(), Vec::new(), Vec::<(usize, &str)>::new());
    let (mut copies, mut copied) = (Copies::default(), HashSet::new());
    let mut around = None;
    for line in printed.lines() {
        if let Some(member) = line.strip_prefix("Dumping ") {
            around = class_around(member);
        }
        let Some(start) = line.find(|c: char| c.is_ascii_alphabetic()) else { continue };
        let words: Vec<_> = line[start..].split(" '").next().unwrap_or_default().split(' ').collect();
        while open.pop_if(|(at, _)| start <= *at).is_some() {}
        if copies.read(start / 2, words[0].as_bytes(), line.as_bytes()) {
            copied.extend(open.last().map(|(_, class)| *class).or(around).map(str::to_owned));
        }
        let class = words.iter().position(|w| matches!(*w, "class" | "struct" | "union"));
        if let (true, Some(name)) = (
            matches!(words[0], "CXXRecordDecl" | "ClassTemplateSpecializationDecl"),
            class.and_then(|i| words.get(i + 1)),
        ) {
            open.push((start, name));
        } else if let ("FieldDecl", Some(class)) = (words[0], open.last().map(|(_, class)| *class).or(around))
            && let Some(name) = words.iter().rfind(|w| !w.ends_with("-linkage"))
        {
            fields.push((class.to_owned(), (*name).to_owned(), words[1], words.contains(&"referenced")));
        }
    }
    for (class, name, address, is_referenced) in fields {
        let is_used = is_referenced && (!copied.contains(&class) || copies.is_used(address));
        *out.entry((class, name)).or_insert(true) &= is_used;
    }
    out
}

/// `A` in `n::A<n::B>::x:`.
fn class_around(member: &str) -> Option<&str> {
    let (mut depth, mut start, mut class) = (0, 0, None);
    for (at, c) in member.char_indices() {
        let is_operator = member[start..].trim_start_matches('~').starts_with("operator");
        depth += i32::from(c == '<' && !is_operator) - i32::from(c == '>' && !is_operator);
        if depth == 0 && member[at..].starts_with("::") {
            class = Some(member[start..at].split('<').next().unwrap_or_default());
            start = at + 2;
        }
    }
    class
}

/// The text outside of all template arguments: `const n::A` for `const n::A<int *>`.
fn without_arguments(text: &str) -> String {
    let mut depth = 0;
    let outside = text.chars().filter(|c| {
        depth += i32::from(*c == '<') - i32::from(*c == '>');
        depth == 0 && *c != '>'
    });
    outside.collect()
}

/// `n::T` in `struct n::T<int>`. An unnamed namespace is empty.
pub fn full_name(of_type: &str) -> String {
    let name = without_arguments(of_type).replace("(anonymous namespace)", "");
    name.trim().rsplit(' ').next().unwrap_or_default().to_owned()
}

pub fn last_name(of_type: &str) -> Option<String> {
    let name = full_name(of_type).rsplit("::").next().unwrap_or_default().to_owned();
    (!name.is_empty() && !of_type.ends_with(['*', '&'])).then_some(name)
}

/// `T` for a field of type `const n::T<int>[2]`. None for a pointer, reference or function.
pub fn class_of(field_type: &str) -> Option<String> {
    let outside = without_arguments(field_type).replace("(anonymous namespace)", "");
    let name = outside.split('[').next()?;
    if name.contains(['*', '&', '(']) { None } else { last_name(name) }
}

/// Whether a line of this kind declares a function.
pub fn is_function(kind: &str) -> bool {
    matches!(kind, "FunctionDecl" | "CXXMethodDecl" | "CXXConstructorDecl" | "CXXDestructorDecl" | "CXXConversionDecl")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_which_fields_are_used() {
        let printed = "\
CXXRecordDecl 0x1 <h.h:1:1, col:9> col:43 imported <undeserialized declarations> class A definition
|-CXXRecordDecl 0x2 <col:3, col:9> col:7 imported class B definition
| `-FieldDecl 0x3 <col:3> col:7 imported x 'int'
|-FieldDecl 0x4 <col:3> col:7 imported referenced x 'int'
`-FieldDecl 0x5 <col:3> col:7 imported y 'int' external-linkage
";
        let used = used_in(printed);
        let of = |class: &str, field: &str| used.get(&(class.to_owned(), field.to_owned())).copied();
        assert_eq!(
            [of("A", "x"), of("B", "x"), of("A", "y"), of("A", "z")],
            [Some(true), Some(false), Some(false), None]
        );
    }

    #[test]
    fn finds_the_class_of_a_field() {
        assert_eq!(class_of("const n::T<int *>[2]").as_deref(), Some("T"));
        assert_eq!(class_of("Pool<int>::Handle").as_deref(), Some("Handle"));
        for other in
            ["std::vector<int> *const", "std::vector<int> *[4]", "void (*)(const std::vector<int> &)", "T<int> &"]
        {
            assert_eq!(class_of(other), None, "{other}");
        }
        assert_eq!(full_name("struct std::hash<n::Key>"), "std::hash");
    }

    #[test]
    fn finds_the_class_of_a_member() {
        assert_eq!(class_around("n::A<n::B, 2>::x:"), Some("A"));
        assert_eq!(class_around("n::A::operator<<:"), Some("A"));
        assert_eq!(class_around("n::A::B::~B:"), Some("B"));
        assert_eq!(class_around("x:"), None);
    }

    #[test]
    fn reads_members_that_are_printed_alone() {
        let printed = "\
Dumping n::A::x:
FieldDecl 0x1 <h.h:1:1, col:9> col:43 imported referenced x 'int'

Dumping n::A::B:
CXXRecordDecl 0x2 <h.h:1:1, col:9> col:43 imported class B definition
`-FieldDecl 0x3 <col:3> col:7 imported x 'int'

Dumping n::A::y:
FieldDecl 0x4 <h.h:1:1, col:9> col:43 imported y 'int'
";
        let of = |printed: &str| {
            let used = used_in(printed);
            [("A", "x"), ("B", "x"), ("A", "y")].map(|(class, field)| used[&(class.to_owned(), field.to_owned())])
        };
        assert_eq!(of(printed), [true, false, false]);
        let copy = "Dumping n::A::A:\nCXXConstructorDecl 0x5 <col:7> col:7 implicit used A 'void (const A &)'\n\
            `-CompoundStmt 0x6 <col:7>\n";
        assert_eq!(of(&format!("{printed}{copy}")), [false, false, false]);
        let get = "Dumping n::A::get:\nCXXMethodDecl 0x7 <col:7> col:7 get 'int ()'\n\
            `-MemberExpr 0x8 <col:7> 'int' lvalue ->x 0x1\n";
        assert_eq!(of(&format!("{printed}{copy}{get}")), [true, false, false]);
    }

    #[test]
    fn a_copy_is_no_use() {
        let printed = "\
CXXRecordDecl 0x1 <h.h:1:1, col:9> col:43 imported class A definition
|-FieldDecl 0x2 <col:3> col:7 imported referenced x 'int'
`-CXXConstructorDecl 0x3 <col:7> col:7 implicit used constexpr A 'void (const A &) noexcept' inline default trivial
  |-CXXCtorInitializer Field 0x2 'x' 'int'
  | `-MemberExpr 0x4 <col:7> 'const int' lvalue .x 0x2
  `-CompoundStmt 0x5 <col:7>
";
        assert_eq!(used_in(printed).into_values().collect::<Vec<_>>(), [false]);
        assert_eq!(used_in(&printed.replace("CompoundStmt", "Other")).into_values().collect::<Vec<_>>(), [true]);
        let of_instance = "\
CXXRecordDecl 0x1 <h.h:1:1, col:9> col:43 imported class A definition
|-FieldDecl 0x2 <col:3> col:7 imported referenced x 'int'
`-ClassTemplateDecl 0x3 <col:3> col:7 imported Key
  `-ClassTemplateSpecializationDecl 0x4 <col:3> col:7 imported struct Key definition implicit_instantiation
    `-CXXConstructorDecl 0x5 <col:7> col:7 implicit used constexpr Key 'void (const Key &) noexcept' inline default
      `-CompoundStmt 0x6 <col:7>
";
        assert_eq!(used_in(of_instance).into_values().collect::<Vec<_>>(), [true]);
    }
}
