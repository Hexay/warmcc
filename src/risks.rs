//! What `fields` lists about private fields, and what clang prints about them after a source.

use crate::copies::Copies;
use std::collections::{HashMap, HashSet};

/// A line of `fields::at_risk`.
pub struct Risk<'a> {
    pub field: &'a str,
    /// The functions its class still lacks, such as `A::f`.
    pub missing: &'a str,
    pub path: &'a str,
    pub class: &'a str,
    /// Whether another class has a field of this name.
    pub is_shared: bool,
}

impl<'a> Risk<'a> {
    pub fn read(line: &'a str) -> Option<Self> {
        let [field, missing, path, class, shared] = *line.split('\t').collect::<Vec<_>>() else { return None };
        Some(Self { field, missing, path, class, is_shared: shared == "shared" })
    }
}

/// The fields in the classes that clang printed, as class and name, with whether they are used. That is not known for a
/// class of which clang wrote a copy function.
pub fn used_in(printed: &str) -> HashMap<(String, String), bool> {
    let (mut out, mut open) = (HashMap::new(), Vec::<(usize, &str)>::new());
    let (mut copies, mut copied) = (Copies::default(), HashSet::new());
    for line in printed.lines() {
        let Some(start) = line.find(|c: char| c.is_ascii_alphabetic()) else { continue };
        let words: Vec<_> = line[start..].split(" '").next().unwrap_or_default().split(' ').collect();
        while open.pop_if(|(at, _)| start <= *at).is_some() {}
        if copies.read(start / 2, words[0].as_bytes(), line.as_bytes()) {
            copied.extend(open.last().map(|(_, class)| (*class).to_owned()));
        }
        let class = words.iter().position(|w| matches!(*w, "class" | "struct" | "union"));
        if let (true, Some(name)) = (words[0] == "CXXRecordDecl", class.and_then(|i| words.get(i + 1))) {
            open.push((start, name));
        } else if let ("FieldDecl", Some((_, class))) = (words[0], open.last())
            && let Some(name) = words.iter().rfind(|w| !w.ends_with("-linkage"))
        {
            *out.entry(((*class).to_owned(), (*name).to_owned())).or_insert(true) &= words.contains(&"referenced");
        }
    }
    out.iter_mut().filter(|((class, _), _)| copied.contains(class)).for_each(|(_, used)| *used = false);
    out
}

/// `T` in `const ns::T<int>[2]`, or nothing for a pointer or reference.
pub fn last_name(of_type: &str) -> Option<String> {
    let name = of_type.split(['<', '[']).next()?.trim_end();
    let name = name.rsplit([':', ' ']).next().filter(|n| !n.is_empty())?;
    (!of_type.ends_with(['*', '&'])).then(|| name.to_owned())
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
    }
}
