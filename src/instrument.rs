//! Rewrites preprocessed headers so that clang lists every concept it checks: `concept C = E;` becomes
//! `concept C = asked<n, T> && (E) && yes<n, T>;`, and so do `requires` clauses with a `requires` expression in them.

use crate::declarations::{after, closing, words};
use crate::templates::{
    Parameter, arguments, clause_end, declared_name, lists, may_change, namespace, numbered, one_line, parameter,
    skip_space, spell_out, split,
};
use crate::text::{first_word, number, quoted, raw_string};
use std::collections::{BTreeSet, HashMap};

pub const PROBE: &str = "template <class T> struct __wcc_t; template <auto V> struct __wcc_v;\n\
    template <int N, class... T> constexpr bool __wcc_asked = true;\n\
    template <int N, class... T> constexpr bool __wcc_yes = true;\n";

/// A concept, or a clause that must be made one to ask it again.
#[derive(Debug, Default)]
pub struct Constraint {
    pub name: String,
    /// Defines the concept, if the headers do not.
    pub definition: String,
    /// Of the standard library, whose answers about its own types a project may not change.
    pub in_std: bool,
    pub can_be_asked: bool,
}

pub struct Rewritten {
    pub text: String,
    pub constraints: Vec<Constraint>,
    /// Something was not understood, so a question may be missing.
    pub unclear: bool,
}

struct Rewriter<'a> {
    text: &'a str,
    out: String,
    copied: usize,
    concepts: BTreeSet<&'a str>,
    found: Vec<Constraint>,
    clauses: HashMap<String, usize>,
    /// What stands before each open `{`.
    scopes: Vec<&'a str>,
    system: bool,
    unclear: bool,
}

impl<'a> Rewriter<'a> {
    fn namespaces(&self) -> Vec<&'a str> {
        self.scopes
            .iter()
            .filter_map(|h| h.rsplit_once("namespace").map(|(_, rest)| namespace(rest)))
            .flatten()
            .collect()
    }

    fn in_std(&self) -> bool {
        self.system && self.namespaces().first().is_some_and(|n| matches!(first_word(n), "std" | "__gnu_cxx"))
    }

    /// The template parameters in all these heads. Of two with the same name the inner one counts.
    fn parameters<'b>(&self, heads: impl Iterator<Item = &'b str>) -> Vec<Parameter> {
        let mut found: Vec<Parameter> = Vec::new();
        for p in heads.flat_map(lists).flat_map(split).filter_map(|p| parameter(p, &self.concepts)) {
            found.retain(|q| q.name != p.name);
            found.push(p);
        }
        found
    }

    fn wrap(&mut self, from: usize, to: usize, n: usize, parameters: &[Parameter]) {
        let one = |p: &Parameter| {
            let kind = if p.is_type { 't' } else { 'v' };
            format!(", ::__wcc_{kind}<{}>{}", p.passed, if p.is_pack { "..." } else { "" })
        };
        let list: String = parameters.iter().map(one).collect();
        self.out += &self.text[self.copied..from];
        self.out += &format!(" (::__wcc_asked<{n}{list}> && ({}) && ::__wcc_yes<{n}{list}>)", &self.text[from..to]);
        self.copied = to;
    }

    /// A parameter of a concept, which gets a name if it has none.
    fn named_parameter(&mut self, i: usize, text: &'a str) -> Option<Parameter> {
        let declared = text.split('=').next()?.trim_end();
        if !declared.ends_with("...") && declared.trim_start() != first_word(declared.trim_start()) {
            return parameter(text, &self.concepts);
        }
        let named = format!("{declared} __wcc_u{i}");
        let end = text.as_ptr() as usize - self.text.as_ptr() as usize + declared.len();
        self.out += &self.text[self.copied..end];
        self.out += &named[declared.len()..];
        self.copied = end;
        parameter(&named, &self.concepts)
    }

    /// At `concept`. Returns where it ends.
    fn concept(&mut self, start: usize, at: usize) -> Option<usize> {
        let name_at = skip_space(self.text, at + "concept".len());
        let name = first_word(&self.text[name_at..]);
        let equals = name_at + self.text[name_at..].find('=')?;
        let mut end = equals + 1;
        loop {
            let c = self.text[end..].chars().next()?;
            end += match c {
                ';' => break,
                '(' => closing(&self.text[end..], '(', ')')? + 1,
                '{' => closing(&self.text[end..], '{', '}')? + 1,
                '"' | '\'' => quoted(&self.text[end..], c),
                _ => c.len_utf8(),
            };
        }
        let list = *lists(&self.text[start..at]).first()?;
        let all = split(list);
        let parameters: Vec<_> = all.iter().enumerate().filter_map(|(i, p)| self.named_parameter(i, p)).collect();
        let path = self.namespaces().into_iter().chain([name]).collect::<Vec<_>>().join("::");
        let (in_std, can_be_asked) = (self.in_std(), parameters.len() == all.len());
        self.found.push(Constraint { name: format!("::{path}"), definition: String::new(), in_std, can_be_asked });
        self.wrap(equals + 1, end, self.found.len() - 1, &parameters);
        Some(end)
    }

    /// At the `requires` of a clause. Returns where it ends.
    fn clause(&mut self, start: usize, at: usize) -> Option<usize> {
        let from = at + "requires".len();
        let end = clause_end(self.text, from)?;
        let expression = &self.text[from..end];
        // Those of the standard library use names that only mean something where they stand.
        if self.in_std() || !may_change(expression) {
            return Some(end);
        }
        let head = &self.text[start..at];
        let known = self.parameters(self.scopes.iter().copied().chain([head]));
        let named = |name: &str| !name.is_empty() && words(expression).any(|w| w == name);
        // It may use the parameters of its function. Those with `auto` get a type parameter of their own.
        let (mut own, mut used) = (Vec::new(), Vec::new());
        for argument in arguments(head).into_iter().filter(|a| named(declared_name(a))) {
            let name = declared_name(argument);
            if words(argument).any(|w| w == "auto") {
                let (kind, is_pack) = (format!("__wcc_p{}", own.len()), argument.contains("..."));
                let dots = if is_pack { "..." } else { "" };
                used.push(format!("{kind}{dots} {name}"));
                let (text, passed) = (format!("class{dots} {kind}"), format!("decltype({name})"));
                own.push(Parameter { name: kind, passed, text, is_type: true, is_pack });
            } else {
                used.push(one_line(argument));
            }
        }
        let used = used.join(", ");
        let is_used = |p: &&Parameter| words(expression).chain(words(&used)).any(|w| w == p.name);
        let mut parameters: Vec<_> = known.iter().filter(is_used).cloned().chain(own).collect();
        // Clang allows one pack, at the end.
        parameters.sort_by_key(|p| p.is_pack);
        let can_be_asked = !parameters.is_empty() && parameters.iter().filter(|p| p.is_pack).count() < 2;
        if parameters.is_empty() {
            parameters = known;
        }
        let list = parameters.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(", ");
        let (mut line, mut used) = (one_line(expression), used);
        for head in &self.scopes {
            (line, used) = (spell_out(head, &line), spell_out(head, &used));
        }
        if !used.is_empty() {
            line = format!("requires ({used}) {{ requires {line}; }}");
        }
        let namespaces = self.namespaces();
        let names: Vec<_> = parameters.iter().map(|p| p.name.as_str()).collect();
        let key = format!("{namespaces:?} {}", numbered(&format!("{list} : {line}"), &names));
        let next = self.found.len();
        // A function and its definition must keep the same clause.
        let n = *self.clauses.entry(key).or_insert(next);
        if n == next {
            let name = format!("__wcc_clause{n}");
            let open: String = namespaces.iter().map(|n| format!("namespace {n} {{ ")).collect();
            let close = "} ".repeat(namespaces.len());
            let definition = format!("{open}template <{list}> concept {name} = {line}; {close}");
            let path = namespaces.into_iter().chain([name.as_str()]).collect::<Vec<_>>().join("::");
            self.found.push(Constraint { name: format!("::{path}"), definition, in_std: false, can_be_asked });
        }
        self.wrap(from, end, n, &parameters);
        Some(end)
    }

    /// Whether `requires` starts a clause here, and not an expression.
    fn starts_clause(&self, start: usize, at: usize, last: &str, last_char: char) -> bool {
        // `f() && requires` is a clause of a function, if nothing before it makes it an expression.
        let after_function = || {
            let head = self.text[start..at].trim_end().trim_end_matches('&').trim_end();
            let depth = |open, close| head.matches(open).count() == head.matches(close).count();
            let ends = head.ends_with(')') || matches!(declared_name(head), "const" | "volatile");
            let is_value = matches!(first_word(head.trim_start()), "return" | "co_return" | "co_yield" | "throw");
            let assigns = split(head).len() == 1 && head.split('(').next().is_some_and(|h| h.contains('='));
            ends && depth('(', ')') && !is_value && !assigns
        };
        last != "return" && !"=|(!,{;?:".contains(last_char) && (last_char != '&' || after_function())
    }

    fn run(&mut self) {
        let text = self.text;
        let (mut at, mut start, mut last, mut last_char) = (0, 0, "", ' ');
        while let Some(c) = text[at..].chars().next() {
            let rest = &text[at..];
            let word = if c.is_ascii_digit() { number(rest) } else { first_word(rest) };
            let mut next = at + if word.is_empty() { c.len_utf8() } else { word.len() };
            match c {
                '#' => {
                    let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
                    if line.starts_with("# ") {
                        let flags = line.rsplit('"').next().unwrap_or_default();
                        self.system = flags.split(' ').any(|f| f == "3");
                    }
                    next = at + line.len();
                }
                '"' if last.ends_with('R') && text[..at].ends_with(last) => next = at + raw_string(rest),
                '"' | '\'' => next = at + quoted(rest, c),
                '{' => self.scopes.push(&text[start..at]),
                '}' => drop(self.scopes.pop()),
                _ if word == "concept" => {
                    let end = self.concept(start, at);
                    self.unclear |= end.is_none();
                    next = end.unwrap_or(next);
                }
                // After any of these it is an expression.
                _ if word == "requires" && self.starts_clause(start, at, last, last_char) => {
                    let end = self.clause(start, at);
                    self.unclear |= end.is_none();
                    next = end.unwrap_or(next);
                }
                _ => {}
            }
            // A line marker can stand between a template's parameters and the rest.
            if matches!(c, '{' | '}' | ';') || (c == '#' && text[start..at].trim().is_empty()) {
                start = next;
            }
            if !c.is_whitespace() {
                last_char = c;
                last = word;
            }
            at = next;
        }
        self.out += &text[self.copied..];
    }
}

/// The new text, and what each number in it stands for. Nothing if the headers have no concepts.
pub fn instrument(text: &str) -> Option<Rewritten> {
    let concepts: BTreeSet<_> = after(text, &["concept"]).collect();
    let clauses = words(text).any(|w| w == "requires");
    if concepts.is_empty() && !clauses {
        return None;
    }
    let (out, found) = (String::from(PROBE), Vec::new());
    let clauses = HashMap::new();
    let scopes = Vec::new();
    let mut r = Rewriter { text, out, copied: 0, concepts, found, clauses, scopes, system: false, unclear: false };
    r.run();
    let Rewriter { out, found, unclear, .. } = r;
    (unclear || !found.is_empty()).then_some(Rewritten { text: out, constraints: found, unclear })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_concepts_and_clauses() {
        let text = "# 1 \"/usr/s\" 3\ninline namespace a { template <class T, int N = 3> concept C = N > 1 && requires(T t) { f(t); }; }\n\
            # 1 \"h\"\nnamespace __attribute__((x(1))) b __attribute__((y)) { template <class T> struct S { template <a::C<2> U> void g(U u) requires requires { u + T(); } && C<U, 1> { h(\"requires\"); } };\n\
            template <class T> requires (is<T>::value) void k(); bool x = requires { 1; }; }";
        let Rewritten { text: new, constraints: found, .. } = instrument(text).unwrap();
        let list = "0, ::__wcc_t<T>, ::__wcc_v<N>>";
        assert!(
            new.contains(&format!(
                "concept C = (::__wcc_asked<{list} && ( N > 1 && requires(T t) {{ f(t); }}) && ::__wcc_yes<{list});"
            )),
            "{new}"
        );
        assert!(
            new.contains(
                "requires (::__wcc_asked<1, ::__wcc_t<T>, ::__wcc_t<U>> && ( requires { u + T(); } && C<U, 1>) && "
            ),
            "{new}"
        );
        assert!(new.ends_with("requires (is<T>::value) void k(); bool x = requires { 1; }; }"), "{new}");
        assert_eq!(found.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["::a::C", "::b::__wcc_clause1"]);
        assert!(!found[0].in_std && found[1].can_be_asked);
        let definition = "namespace b { template <class T, class U> concept __wcc_clause1 = requires (U u) { requires requires { u + T(); } && C<U, 1>; }; } ";
        assert_eq!(found[1].definition, definition);
    }

    #[test]
    fn names_the_parameters_of_concepts() {
        let new = instrument("template <class = int, typename...> concept C = true;").unwrap();
        assert!(new.text.contains("<class __wcc_u0 = int, typename... __wcc_u1> concept C"), "{}", new.text);
        assert!(new.text.contains("__wcc_t<__wcc_u1>...") && new.constraints[0].can_be_asked, "{}", new.text);
    }

    #[test]
    fn leaves_other_text_alone() {
        assert!(instrument("int concepts = 1; int f() { return 2; }").is_none());
    }
}
