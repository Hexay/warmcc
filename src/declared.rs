//! Names in the lines of clang's `-ast-dump`.

use crate::defined::operator_name;
use crate::risks::is_function;
use crate::text::is_word;
use crate::uses::looks_like_field;
use std::collections::HashMap;

/// How many declarations have a name. Only those that can be mistaken for a field count.
#[derive(Default)]
pub struct Names(HashMap<String, u32>);

impl Names {
    pub fn read(&mut self, kind: &str, words: &[&str]) {
        let is_other =
            matches!(kind, "VarDecl" | "EnumConstantDecl" | "TypedefDecl" | "TypeAliasDecl") || is_function(kind);
        // Clang writes `cinit` and the like after the type, which is not here.
        if let Some(name) = words.last()
            && (kind == "FieldDecl" || (is_other && looks_like_field(name)))
        {
            *self.0.entry((*name).to_owned()).or_default() += 1;
        }
    }

    pub fn is_shared(&self, name: &str) -> bool {
        self.0.get(name).is_some_and(|n| *n > 1)
    }
}

pub fn operator_in(before_type: &str) -> Option<String> {
    before_type
        .split_once(" operator")
        .filter(|(_, rest)| !rest.starts_with(is_word))
        .map(|(_, rest)| operator_name(rest))
}
