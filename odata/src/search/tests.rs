use super::*;

/// Kompakte Schreibweise des Syntaxbaums fuer Vergleiche.
fn show(expr: &SearchExpr) -> String {
    match expr {
        SearchExpr::Term(t) => format!("[{t}]"),
        SearchExpr::Not(e) => format!("!{}", show(e)),
        SearchExpr::And(a, b) => format!("({} & {})", show(a), show(b)),
        SearchExpr::Or(a, b) => format!("({} | {})", show(a), show(b)),
    }
}

fn parsed(input: &str) -> String {
    show(&SearchExpr::parse(input).unwrap().unwrap())
}

#[test]
fn words_and_phrases_are_combined_with_and() {
    assert_eq!(parsed("foo"), "[foo]");
    assert_eq!(parsed("foo bar"), "([foo] & [bar])");
    assert_eq!(parsed(r#""foo bar" "baz""#), "([foo bar] & [baz])");
    assert_eq!(parsed("foo AND bar"), "([foo] & [bar])");
}

#[test]
fn operators_follow_precedence_and_parentheses() {
    assert_eq!(parsed("a b OR c"), "(([a] & [b]) | [c])");
    assert_eq!(parsed("a (b OR c)"), "([a] & ([b] | [c]))");
    assert_eq!(parsed("a NOT b"), "([a] & ![b])");
    assert_eq!(parsed("NOT (a OR b)"), "!([a] | [b])");
}

#[test]
fn only_unquoted_uppercase_words_are_operators() {
    assert_eq!(parsed("not or"), "([not] & [or])");
    assert_eq!(parsed(r#""OR""#), "[OR]");
}

#[test]
fn operators_without_operand_are_words() {
    assert_eq!(parsed("OR"), "[OR]");
    assert_eq!(parsed("NOT"), "[NOT]");
    assert_eq!(parsed("sap OR"), "([sap] & [OR])");
    assert_eq!(parsed("AND sap"), "([AND] & [sap])");
    assert_eq!(parsed("sap NOT"), "([sap] & [NOT])");
    assert_eq!(parsed("a AND OR b"), "(([a] & [OR]) & [b])");
    assert_eq!(parsed("a OR NOT"), "([a] | [NOT])");
    assert_eq!(parsed("(a OR) b"), "(([a] & [OR]) & [b])");
}

#[test]
fn special_characters_and_escapes_are_kept() {
    assert_eq!(parsed("Ärger-100% o'neil"), "([Ärger-100%] & [o'neil])");
    assert_eq!(parsed(r#""a \"b\" c\\d""#), r#"[a "b" c\d]"#);
}

#[test]
fn blank_input_is_no_search() {
    assert_eq!(SearchExpr::parse(""), Ok(None));
    assert_eq!(SearchExpr::parse("  "), Ok(None));
}

#[test]
fn invalid_expressions_are_rejected() {
    for input in ["\"offen", "\"\"", "(a", "a)", "()", "(", "a OR ()"] {
        assert!(SearchExpr::parse(input).is_err(), "{input}");
    }
    assert!(SearchExpr::parse(&"a ".repeat(MAX_TOKENS)).is_ok());
    assert!(SearchExpr::parse(&"a ".repeat(MAX_TOKENS + 1)).is_err());
    assert!(SearchExpr::parse(&"(".repeat(100_000)).is_err());
}

#[test]
fn term_becomes_filter_over_all_fields() {
    let filter = SearchExpr::parse("Foo")
        .unwrap()
        .unwrap()
        .to_filter(&["name", "city"]);
    let expected = Expr::parse(
        "(name ne null and contains(tolower(name),tolower('Foo'))) \
         or (city ne null and contains(tolower(city),tolower('Foo')))",
    )
    .unwrap();
    assert_eq!(filter, expected);
}
