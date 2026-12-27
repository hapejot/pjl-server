use super::*;

#[test]
fn paths_stay_below_the_base() {
    let base = Url::parse("http://media:9000/proxy/").unwrap();
    let url = |path: &str| target_url(&base, path).map(|url| url.to_string());

    assert_eq!(url("a/b/0").unwrap(), "http://media:9000/proxy/a/b/0");
    assert_eq!(
        url("/a/x+y/z=").unwrap(),
        "http://media:9000/proxy/a/x+y/z="
    );
    assert_eq!(
        url("a b/ä?x#y/%2e%2e/..\\..").unwrap(),
        "http://media:9000/proxy/a%20b/%C3%A4%3Fx%23y/%252e%252e/..%5C.."
    );
    assert_eq!(url("//evil/x").unwrap(), "http://media:9000/proxy/evil/x");
    for bad in ["", "/", "..", "a/../../b", "a/./b"] {
        assert!(url(bad).is_err(), "{bad}");
    }
}

#[test]
fn upstream_needs_name_and_plain_http_address() {
    let (name, url) = parse_upstream("media=http://nuc:9000/proxy").unwrap();
    assert_eq!((name.as_str(), url.path()), ("media", "/proxy"));
    for bad in [
        "http://nuc",
        "=http://nuc",
        "a=file:///etc",
        "a=http://user:x@nuc",
        "a=http://nuc/?q",
    ] {
        assert!(parse_upstream(bad).is_err(), "{bad}");
    }
}
