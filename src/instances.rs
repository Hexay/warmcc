//! Whether clang has filled in a template that a class befriends, from what it printed after a source.

use crate::risks::is_function;

/// A class or function that clang filled in, with its depth, and whether all of it is there.
struct Instance {
    depth: usize,
    is_whole: bool,
    awaited: Option<Awaited>,
}

/// A function or member template whose body has not come yet, with their depths. Of a template only the first function
/// counts, as the others are instances.
struct Awaited {
    depth: usize,
    body: usize,
    functions: usize,
}

impl Awaited {
    fn new(kind: &str, depth: usize) -> Self {
        let is_template = kind == "FunctionTemplateDecl";
        Self { depth, body: depth + if is_template { 4 } else { 2 }, functions: usize::from(!is_template) }
    }
}

/// Whether any instance of the template `name` may be complete. Also if clang printed none.
pub fn may_be_complete(printed: &str, name: &str) -> bool {
    let (mut open, mut done) = (None::<Instance>, Vec::new());
    let mut close = |open: &mut Option<Instance>| {
        done.extend(open.take().map(|i| i.is_whole && i.awaited.is_none()));
    };
    for line in printed.lines() {
        let Some(start) = line.find(|c: char| c.is_ascii_alphabetic()) else { continue };
        let node = &line[start..];
        if open.as_ref().is_some_and(|i| start <= i.depth) || node.starts_with("Dumping ") {
            close(&mut open);
        }
        let kind = node.split(' ').next().unwrap_or_default();
        let words = || node.split(" '").next().unwrap_or_default().split(' ');
        let is_named = || words().any(|w| w == name);
        let is_filled = node.contains(" implicit_instantiation") || node.contains(" explicit_");
        let Some(instance) = &mut open else {
            if kind == "ClassTemplateSpecializationDecl" && is_named() {
                let is_whole = words().any(|w| w == "definition");
                open = Some(Instance { depth: start, is_whole, awaited: None });
            } else if is_function(kind) && is_filled && is_named() {
                open = Some(Instance { depth: start, is_whole: true, awaited: Some(Awaited::new(kind, start)) });
            }
            continue;
        };
        if let Some(awaited) = &mut instance.awaited {
            awaited.functions += usize::from(is_function(kind) && start == awaited.depth + 2);
            if start == awaited.body && matches!(kind, "CompoundStmt" | "CXXTryStmt") {
                instance.awaited = None;
            } else if start <= awaited.depth || awaited.functions > 1 {
                (instance.is_whole, instance.awaited) = (false, None);
            }
        }
        let ends = node.rsplit('\'').next().unwrap_or_default();
        let settled =
            words().any(|w| w == "implicit") || ends.split(' ').any(|w| matches!(w, "default" | "delete" | "pure"));
        let is_member = is_function(kind) || kind == "FunctionTemplateDecl";
        if is_member && start == instance.depth + 2 && !settled {
            instance.awaited = Some(Awaited::new(kind, start));
        }
    }
    close(&mut open);
    done.is_empty() || done.contains(&true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_the_body_of_every_function() {
        let class = |functions: &str| {
            format!(
                "Dumping A:\nClassTemplateDecl 0x1 <a> A\n|-CXXRecordDecl 0x2 <a> struct A definition\n| `-CXXMethodDecl 0x3 <a> f 'int ()'\n\
                `-ClassTemplateSpecializationDecl 0x4 <a> struct A definition implicit_instantiation\n{functions}"
            )
        };
        let body = "  |-CXXMethodDecl 0x5 <a> f 'int ()' implicit_instantiation\n  | `-CompoundStmt 0x6 <a>\n";
        let none = "  |-CXXMethodDecl 0x7 <a> g 'int ()'\n";
        let settled = "  `-CXXConstructorDecl 0x8 <a> A 'void ()' default\n";
        assert!(may_be_complete(&class(&format!("{body}{settled}")), "A"));
        assert!(!may_be_complete(&class(&format!("{body}{none}{settled}")), "A"));
        assert!(!may_be_complete(&class(&format!("{none}{body}")), "A"));
        assert!(!may_be_complete("`-ClassTemplateSpecializationDecl 0x4 <a> struct A\n", "A"));
        assert!(may_be_complete("", "A"));
        let template = "  |-FunctionTemplateDecl 0x5 <a> t\n  | |-CXXMethodDecl 0x7 <a> t 'int (T)'\n";
        let (whole, filled) = ("  | | `-CompoundStmt 0x6 <a>\n", "  | `-CXXMethodDecl 0x7 <a> t 'int (int)'\n");
        assert!(may_be_complete(&class(&format!("{template}{whole}{filled}{whole}")), "A"));
        assert!(!may_be_complete(&class(&format!("{template}{filled}{whole}")), "A"));
        assert!(!may_be_complete(&class(template), "A"));
        assert!(!may_be_complete("FunctionDecl 0x1 <a> peek 'int ()' implicit_instantiation\n", "peek"));
        assert!(may_be_complete(
            "FunctionDecl 0x1 <a> peek 'int ()' implicit_instantiation\n`-CompoundStmt 0x6 <a>\n",
            "peek"
        ));
    }
}
