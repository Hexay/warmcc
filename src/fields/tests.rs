use super::*;

const DUMP: &str = "\
|-CXXRecordDecl 0x1 <h.h:1:1, line:9:1> line:1:7 class A definition
| |-CXXRecordDecl 0x2 <col:1, col:7> col:7 implicit class A
| |-CXXMethodDecl 0x3 <line:2:3, col:9> col:7 f 'int ()'
| |-CXXMethodDecl 0x4 <line:3:3, col:9> col:7 g 'int ()'
| |-FieldDecl 0x5 <line:4:3, col:7> col:7 unused 'int'
| |-FieldDecl 0x6 <line:5:3, col:7> col:7 referenced used 'int'
| `-FieldDecl 0x7 <line:6:3, col:7> col:7 marked 'int'
|   `-UnusedAttr 0x8 <col:3> maybe_unused
|-CXXRecordDecl 0xb <line:10:1, line:11:1> line:10:7 class B definition
| |-FriendDecl 0xc <col:3, col:9> col:7
| | `-FunctionDecl 0xd parent 0x0 <col:3, col:9> col:7 friend_undeclared operator== 'bool (B, B)' implicit-inline
| |   `-CompoundStmt 0xe <col:20, col:30>
| `-FieldDecl 0xf <col:3, col:7> col:7 fine 'int'
`-CXXMethodDecl 0x9 parent 0x1 prev 0x4 <line:12:1, col:30> col:15 g 'int ()' inline
  `-CompoundStmt 0xa <col:20, col:30>
";

#[test]
fn lists_fields_that_nothing_used_yet() {
    assert_eq!(at_risk(DUMP.as_bytes(), &HashSet::new(), |_| {}).unwrap(), "unused\tA::f\n");
    assert_eq!(at_risk(DUMP.as_bytes(), &["h.h".to_owned()].into(), |_| {}).unwrap(), "");
}

#[test]
fn a_friend_class_must_be_complete_too() {
    let friend = "\
|-CXXRecordDecl 0x1 <h.h:1:1, line:9:1> line:1:7 class A definition
| |-FriendDecl 0x2 <col:3, col:9> col:7 'class Out':'Out'
| `-FieldDecl 0x3 <line:4:3, col:7> col:7 x 'int'
";
    let out = "\
`-CXXRecordDecl 0x4 <line:10:1, line:11:1> line:10:7 class Out definition
  `-CXXMethodDecl 0x5 <line:12:3, col:9> col:7 put 'void ()'
";
    assert_eq!(at_risk(friend.as_bytes(), &HashSet::new(), |_| {}).unwrap(), "x\t+Out\n");
    assert_eq!(at_risk(format!("{friend}{out}").as_bytes(), &HashSet::new(), |_| {}).unwrap(), "x\tOut::put\n");
}

#[test]
fn a_nested_class_and_a_template_are_parts_too() {
    let part = |member: &str, later: &str| {
        let class = "|-CXXRecordDecl 0x1 <h.h:1:1, line:9:1> line:1:7 class A definition\n\
            | |-FieldDecl 0x3 <line:4:3, col:7> col:7 x 'int'\n";
        at_risk(format!("{class}{member}{later}").as_bytes(), &HashSet::new(), |_| {}).unwrap()
    };
    let nested = "| `-CXXRecordDecl 0x2 <col:3, col:9> col:7 struct Impl\n";
    assert_eq!(part(nested, ""), "x\t+Impl\n");
    let newer = nested.replace("Impl", "Impl external-linkage");
    assert_eq!(part(&newer, ""), "x\t+Impl\n");
    assert_eq!(part(nested, "|-CXXRecordDecl 0x4 parent 0x1 prev 0x2 <col:1> col:3 struct Impl definition\n"), "");
    let template =
        "| `-FunctionTemplateDecl 0x2 <col:3, col:9> col:7 f\n|   `-CXXMethodDecl 0x5 <col:3> col:7 f 'T ()'\n";
    assert_eq!(part(template, ""), "x\tA::f\n");
    assert_eq!(part(&template.replace(" f\n", " f external-linkage\n"), ""), "x\tA::f\n");
    let body = "|-FunctionTemplateDecl 0x6 parent 0x1 prev 0x2 <col:3> col:7 f\n\
        | `-CXXMethodDecl 0x7 parent 0x1 prev 0x5 <col:3> col:7 f 'T ()'\n|   `-CompoundStmt 0x8 <col:3>\n";
    assert_eq!(part(template, body), "");
}
