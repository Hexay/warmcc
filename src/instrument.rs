//! Rewrites preprocessed headers so that clang lists every concept it checks: `concept C = E;` becomes
//! `concept C = asked<n, T> && (E) && yes<n, T>;`, and so do `requires` clauses with a `requires` expression in them.

use crate::declarations::{after, closing, words};
use crate::templates::{
    Parameter, arguments, clause_end, lists, namespace, one_line, parameter, skip_space, spell_out, split,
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
    pub in_system_header: bool,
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
}

impl<'a> Rewriter<'a> {
    fn namespaces(&self) -> Vec<&'a str> {
        self.scopes
            .iter()
            .filter_map(|h| h.rsplit_once("namespace").map(|(_, rest)| namespace(rest)))
            .flatten()
            .collect()
    }

    fn wrap(&mut self, from: usize, to: usize, n: usize, parameters: &[Parameter]) {
        let one = |p: &Parameter| {
            let kind = if p.is_type { 't' } else { 'v' };
            format!(", ::__wcc_{kind}<{}>{}", p.name, if p.is_pack { "..." } else { "" })
        };
        let list: String = parameters.iter().map(one).collect();
        self.out += &self.text[self.copied..from];
        self.out += &format!(" (::__wcc_asked<{n}{list}> && ({}) && ::__wcc_yes<{n}{list}>)", &self.text[from..to]);
        self.copied = to;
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
        let parameters: Option<Vec<_>> = split(list).into_iter().map(|p| parameter(p, &self.concepts)).collect();
        if let Some(parameters) = parameters {
            let path = self.namespaces().into_iter().chain([name]).collect::<Vec<_>>().join("::");
            let name = format!("::{path}");
            self.found.push(Constraint { name, definition: String::new(), in_system_header: self.system });
            self.wrap(equals + 1, end, self.found.len() - 1, &parameters);
        }
        Some(end)
    }

    /// At the `requires` of a clause. Returns where it ends.
    fn clause(&mut self, start: usize, at: usize) -> Option<usize> {
        let from = at + "requires".len();
        let end = clause_end(self.text, from)?;
        let expression = &self.text[from..end];
        // Those of the standard library use names that only mean something where they stand.
        if self.system || !words(expression).any(|w| w == "requires") {
            return Some(end);
        }
        let heads = self.scopes.iter().copied().chain([&self.text[start..at]]);
        let all = heads.flat_map(lists).flat_map(split);
        // It may use the parameters of its function.
        let arguments = arguments(&self.text[start..at]).unwrap_or_default();
        let mut parameters: Vec<Parameter> = Vec::new();
        for p in all.filter_map(|p| parameter(p, &self.concepts)) {
            if words(expression).chain(words(&arguments)).any(|w| w == p.name) {
                parameters.retain(|q| q.name != p.name);
                parameters.push(p);
            }
        }
        // Clang allows one pack, at the end.
        parameters.sort_by_key(|p| p.is_pack);
        let list = parameters.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join(", ");
        if parameters.is_empty() || parameters.iter().filter(|p| p.is_pack).count() > 1 {
            return Some(end);
        }
        let namespaces = self.namespaces();
        let key = format!("{namespaces:?} {list} {expression}");
        let next = self.found.len();
        // A function and its definition must keep the same clause.
        let n = *self.clauses.entry(key).or_insert(next);
        if n == next {
            let name = format!("__wcc_clause{n}");
            let (mut line, mut arguments) = (one_line(expression), one_line(&arguments));
            for head in &self.scopes {
                (line, arguments) = (spell_out(head, &line), spell_out(head, &arguments));
            }
            if !arguments.is_empty() {
                line = format!("requires ({arguments}) {{ requires {line}; }}");
            }
            let open: String = namespaces.iter().map(|n| format!("namespace {n} {{ ")).collect();
            let close = "} ".repeat(namespaces.len());
            let definition = format!("{open}template <{list}> concept {name} = {line}; {close}");
            let path = namespaces.into_iter().chain([name.as_str()]).collect::<Vec<_>>().join("::");
            self.found.push(Constraint { name: format!("::{path}"), definition, in_system_header: self.system });
        }
        self.wrap(from, end, n, &parameters);
        Some(end)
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
                _ if word == "concept" => next = self.concept(start, at).unwrap_or(next),
                // After any of these it is an expression.
                _ if word == "requires" && last != "return" && !"=&|(!,{;?:".contains(last_char) => {
                    next = self.clause(start, at).unwrap_or(next);
                }
                _ => {}
            }
            if matches!(c, '{' | '}' | ';' | '#') {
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
pub fn instrument(text: &str) -> Option<(String, Vec<Constraint>)> {
    let concepts: BTreeSet<_> = after(text, &["concept"]).collect();
    let clauses = words(text).any(|w| w == "requires");
    if concepts.is_empty() && !clauses {
        return None;
    }
    let (out, found) = (String::from(PROBE), Vec::new());
    let clauses = HashMap::new();
    let mut r = Rewriter { text, out, copied: 0, concepts, found, clauses, scopes: Vec::new(), system: false };
    r.run();
    (!r.found.is_empty()).then_some((r.out, r.found))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_concepts_and_clauses() {
        let text = "# 1 \"/usr/s\" 3\ninline namespace a { template <class T, int N = 3> concept C = N > 1 && requires(T t) { f(t); }; }\n\
            # 1 \"h\"\nnamespace __attribute__((x(1))) b __attribute__((y)) { template <class T> struct S { template <a::C<2> U> void g(U u) requires requires { u + T(); } && C<U, 1> { h(\"requires\"); } };\n\
            template <class T> requires (sizeof(T) > 2) void k(); bool x = requires { 1; }; }";
        let (new, found) = instrument(text).unwrap();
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
        assert!(new.ends_with("requires (sizeof(T) > 2) void k(); bool x = requires { 1; }; }"), "{new}");
        assert_eq!(found.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["::a::C", "::b::__wcc_clause1"]);
        assert!(found[0].in_system_header && !found[1].in_system_header);
        let definition = "namespace b { template <class T, class U> concept __wcc_clause1 = requires (U u) { requires requires { u + T(); } && C<U, 1>; }; } ";
        assert_eq!(found[1].definition, definition);
    }

    #[test]
    fn leaves_other_text_alone() {
        assert!(instrument("int concepts = 1; int f() { return 2; }").is_none());
    }
}
