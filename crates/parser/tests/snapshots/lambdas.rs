//! Lambdas: parameter lists q can't bind.

use q_parser::parse;

/// Each input of the error tables has one error, spanning its listed text.
#[test]
fn error_spans() {
    crate::one_error_each(TOO_MANY_PARAMS);
    crate::one_error_each(PARAM_SLOTS);
}

/// An unclosed parameter list is one error per missing closer.
#[test]
fn unclosed_params() {
    for src in UNCLOSED_PARAMS {
        let errors: Vec<_> = parse(src).errors.into_iter().map(|e| e.message).collect();
        assert_eq!(errors, ["expected RBracket", "expected RBrace"], "{src:?}");
    }
}

const UNCLOSED_PARAMS: &[&str] = &["{[", "{[a;", "{[a:"];

/// Lambdas with more than 8 parameter slots, empty ones included (q 4.1
/// signals `'params`), with the parameter list the error spans.
#[rustfmt::skip]
pub(crate) const TOO_MANY_PARAMS: &[(&str, &str)] = &[
    ("{[a;b;c;d;e;f;g;h;i]1}", "[a;b;c;d;e;f;g;h;i]"),
    ("{[a;b;c;d;e;f;g;h;]1}", "[a;b;c;d;e;f;g;h;]"),
    ("f:{[;;;;;;;;] x}", "[;;;;;;;;]"),
];

/// Lambda parameter slots q can't bind (`'nyi`), with the part the error
/// spans: an expression, a `::`, or an item of anything but a name.
#[rustfmt::skip]
pub(crate) const PARAM_SLOTS: &[(&str, &str)] = &[
    ("{[a b:] 1}", "a b:"), ("{[a/] 1}", "a/"), ("{[+/] 1}", "+/"), ("{[a b+] 1}", "a b+"), ("{['a] 1}", "'a"),
    ("{[$[a;b;c]] 1}", "$[a;b;c]"), ("{[select a from t] 1}", "select a from t"),
    ("{[a+1] a}", "a+1"), ("{[a,b] 1}", "a,b"), ("{[a::1] a}", "a::1"), ("{[a::] 1}", "a::"),
    ("{[a+] 1}", "a+"), ("{[(a+1):1] 1}", "a+1"), ("{[(a+1):] 1}", "a+1"),
    ("{[(a;b) c] 1}", "(a;b) c"), ("{[(a;b)[0]] 1}", "(a;b)[0]"), ("{[a[0] b] 1}", "a[0] b"),
    ("{[count a] 1}", "count a"), ("{[{x} a] 1}", "{x} a"), ("{[(a;b+1)] 1}", "b+1"),
    ("{[([a+1])] 1}", "a+1"), ("{[x;(a;neg b)] 1}", "neg b"),
];
